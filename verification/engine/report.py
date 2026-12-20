import itertools
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import unittest

import impact
import replay_keys

from controls import (BRIDGES, CAS, COMPOSITIONS, CONTROLS, COUNTER, HISTORY, LOCAL_COMPOSITIONS, POLICY, REPLAY,
                      RESOLUTION, ROOT, bridge_material, check_bridge_queries, mutate, sha)

sys.path.insert(0, str(ROOT / "verification/assurance"))
import cash_controls
import inputs
import modules
import treasury
import snapshot
import upstream
import version_scan
import providers


SPOCK_OBLIGATIONS = "crates/norn-skeleton-guard/spock-obligations.json"
ASCII_WS = " \t\n\r\x0c"
ASCII_WS_RE = re.compile(r"[ \t\n\r\x0c]+")


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def _trim_ascii_ws(text):
    return text.strip(ASCII_WS)


def _canonical_ws(text):
    return " ".join(part for part in ASCII_WS_RE.split(text) if part)


def _skip_spock_string(source, start):
    i, n = start + 1, len(source)
    while i < n:
        if source[i] == '"':
            return i + 1
        i += 2 if source[i] == "\\" else 1
    return None


def _strip_spock_comments(source):
    out = []
    i, n = 0, len(source)
    while i < n:
        ch = source[i]
        if ch == '"':
            out.append(ch)
            i += 1
            while i < n and source[i] != '"':
                if source[i] == "\\" and i + 1 < n:
                    out.append(source[i:i + 2])
                    i += 2
                else:
                    out.append(source[i])
                    i += 1
            require(i < n, "unclosed Spock string literal")
            out.append('"')
            i += 1
        elif source.startswith("//", i):
            nl = source.find("\n", i)
            i = n if nl < 0 else nl
        elif source.startswith("/*", i):
            end = source.find("*/", i + 2)
            require(end >= 0, "unclosed Spock block comment")
            out.append(" ")
            i = end + 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _find_matching(source, start, open_ch, close_ch):
    depth = 0
    i, n = start, len(source)
    while i < n:
        ch = source[i]
        if ch == '"':
            nxt = _skip_spock_string(source, i)
            require(nxt is not None, "unclosed Spock string literal")
            i = nxt
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    raise ValueError(f"unclosed {open_ch}")


def _peel_spock_wrappers(expr):
    current = _trim_ascii_ws(expr)
    while True:
        if current.startswith("(") and current.endswith(")"):
            pair = ("(", ")")
        elif current.startswith("{") and current.endswith("}"):
            pair = ("{", "}")
        else:
            break
        try:
            if _find_matching(current, 0, pair[0], pair[1]) == len(current) - 1:
                current = _trim_ascii_ws(current[1:-1])
                continue
        except ValueError:
            break
        break
    return current


def _split_top_level_implies(expr):
    depth = 0
    found = None
    i, n = 0, len(expr)
    while i < n:
        ch = expr[i]
        if ch == '"':
            nxt = _skip_spock_string(expr, i)
            if nxt is None:
                return None
            i = nxt
            continue
        if ch in "({[":
            depth += 1
        elif ch in ")}]":
            depth -= 1
            if depth < 0:
                return None
        elif depth == 0:
            if ch == ";":
                return None
            if expr.startswith("==>", i):
                if found is None:
                    found = i
                i += 3
                continue
        i += 1
    if found is None:
        return None
    return expr[:found], expr[found + 3:]


def _split_top_level_chain(expr, op):
    depth = 0
    parts = []
    start = 0
    i, n = 0, len(expr)
    while i < n:
        ch = expr[i]
        if ch == '"':
            nxt = _skip_spock_string(expr, i)
            if nxt is None:
                return None
            i = nxt
            continue
        if ch in "({[":
            depth += 1
        elif ch in ")}]":
            depth -= 1
            if depth < 0:
                return None
        elif depth == 0:
            if ch == ";":
                return None
            if expr.startswith(op, i):
                parts.append(expr[start:i])
                i += len(op)
                start = i
                continue
        i += 1
    if not parts:
        return None
    parts.append(expr[start:])
    return parts


def _match_spock_cmp(expr, i, n):
    prev_ch = expr[i - 1] if i > 0 else None
    if expr.startswith("==", i):
        next_ch = expr[i + 2] if i + 2 < n else None
        if prev_ch not in {"=", "!", "<", ">"} and next_ch not in {"=", ">"}:
            return "==", 2
    elif expr.startswith("!=", i):
        next_ch = expr[i + 2] if i + 2 < n else None
        if prev_ch not in {"=", "!", "<", ">"} and next_ch != "=":
            return "!=", 2
    elif expr.startswith("<=", i):
        next_ch = expr[i + 2] if i + 2 < n else None
        if prev_ch not in {"<", "="} and next_ch != "=":
            return "<=", 2
    elif expr.startswith(">=", i):
        next_ch = expr[i + 2] if i + 2 < n else None
        if prev_ch not in {">", "="} and next_ch != "=":
            return ">=", 2
    elif expr[i] == "<":
        next_ch = expr[i + 1] if i + 1 < n else None
        if prev_ch != "<" and next_ch not in {"=", "<"}:
            return "<", 1
    elif expr[i] == ">":
        next_ch = expr[i + 1] if i + 1 < n else None
        if prev_ch not in {">", "=", "-"} and next_ch not in {"=", ">"}:
            return ">", 1
    return None


def _split_top_level_cmp(expr):
    depth = 0
    found = None
    i, n = 0, len(expr)
    while i < n:
        ch = expr[i]
        if ch == '"':
            nxt = _skip_spock_string(expr, i)
            if nxt is None:
                return None
            i = nxt
            continue
        if ch in "({[":
            depth += 1
        elif ch in ")}]":
            depth -= 1
            if depth < 0:
                return None
        elif depth == 0:
            if expr.startswith(("&&", "||", "==>"), i) or ch == ";":
                return None
            matched = _match_spock_cmp(expr, i, n)
            if matched is not None:
                if found is not None:
                    return None
                op, width = matched
                found = (op, i, width)
                i += width
                continue
        i += 1
    if found is None:
        return None
    op, pos, width = found
    return op, expr[:pos], expr[pos + width:]


def _trivial_spock_truth(body):
    current = _peel_spock_wrappers(body)
    if current in {"", "true"}:
        return True
    if current == "false":
        return False
    imp = _split_top_level_implies(current)
    if imp is not None:
        lhs, rhs = imp
        lhs_val = _trivial_spock_truth(lhs)
        rhs_val = _trivial_spock_truth(rhs)
        if lhs_val is False or rhs_val is True:
            return True
        if lhs_val is True and rhs_val is False:
            return False
        left = _canonical_ws(_peel_spock_wrappers(lhs))
        right = _canonical_ws(_peel_spock_wrappers(rhs))
        return True if (left and left == right) else None
    disj = _split_top_level_chain(current, "||")
    if disj is not None:
        all_false = True
        for part in disj:
            val = _trivial_spock_truth(part)
            if val is True:
                return True
            if val is None:
                all_false = False
        return False if all_false else None
    conj = _split_top_level_chain(current, "&&")
    if conj is not None:
        all_true = True
        for part in conj:
            val = _trivial_spock_truth(part)
            if val is False:
                return False
            if val is None:
                all_true = False
        return True if all_true else None
    cmp_parts = _split_top_level_cmp(current)
    if cmp_parts is not None:
        op, lhs, rhs = cmp_parts
        left = _canonical_ws(_peel_spock_wrappers(lhs))
        right = _canonical_ws(_peel_spock_wrappers(rhs))
        if left and left == right:
            return op in {"==", "<=", ">="}
        return None
    if current.startswith("!"):
        inner = _trivial_spock_truth(current[1:])
        return None if inner is None else (not inner)
    return None


def _is_trivial_spock_body(body):
    return _trivial_spock_truth(body) is not None


def _split_top_level_commas(expr):
    depth = 0
    parts = []
    start = 0
    i, n = 0, len(expr)
    while i < n:
        ch = expr[i]
        if ch == '"':
            nxt = _skip_spock_string(expr, i)
            if nxt is None:
                break
            i = nxt
            continue
        if ch in "({[":
            depth += 1
        elif ch in ")}]":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            parts.append(expr[start:i])
            i += 1
            start = i
            continue
        i += 1
    parts.append(expr[start:])
    return parts


def _is_trivial_spock_next(body):
    current = _peel_spock_wrappers(body)
    if current in {"", "self", "true", "false"}:
        return True
    if current.startswith("any"):
        rest = _trim_ascii_ws(current[3:])
        if rest.startswith("{") and rest.endswith("}"):
            try:
                if _find_matching(rest, 0, "{", "}") == len(rest) - 1:
                    return all(_is_trivial_spock_next(item) for item in _split_top_level_commas(rest[1:-1]))
            except ValueError:
                pass
    return False


def _extract_model_binding(model_body, model, field):
    found = None
    pattern = re.compile(rf"(?<![A-Za-z0-9_:])({re.escape(field)})(?![A-Za-z0-9_])[ \t\n\r\x0c]*=", re.ASCII)
    pos = 0
    while True:
        fm = pattern.search(model_body, pos)
        if fm is None:
            break
        semi = model_body.find(";", fm.end())
        require(semi >= 0, f"{model}: unterminated {field} binding")
        target = _trim_ascii_ws(model_body[fm.end():semi])
        require(re.fullmatch(r"State::[A-Za-z_][A-Za-z0-9_]*", target, re.ASCII),
                f"{model}: invalid {field} binding {target}")
        require(found is None, f"{model}: duplicate {field} binding")
        found = target.split("::", 1)[1]
        pos = semi + 1
    require(found is not None, f"{model}: missing {field} binding")
    return found


def _extract_spock_items(stripped, keyword, model):
    items = {}
    pattern = re.compile(rf"\b{keyword}[ \t\n\r\x0c]+([A-Za-z_][A-Za-z0-9_]*)[ \t\n\r\x0c]*\(", re.ASCII)
    pos = 0
    while True:
        fm = pattern.search(stripped, pos)
        if fm is None:
            break
        name = fm.group(1)
        require(name not in items, f"{model}: duplicate {keyword} {name}")
        paren_end = _find_matching(stripped, fm.end() - 1, "(", ")")
        brace_open = stripped.find("{", paren_end + 1)
        require(brace_open >= 0, f"{model}: missing body for {keyword} {name}")
        brace_end = _find_matching(stripped, brace_open, "{", "}")
        full = _canonical_ws(stripped[fm.start():brace_end + 1])
        body = _canonical_ws(stripped[brace_open + 1:brace_end])
        items[name] = (full, body)
        pos = brace_end + 1
    return items


def extract_spock_obligations(source, model):
    stripped = _strip_spock_comments(source)
    matches = list(re.finditer(rf"\bmodel[ \t\n\r\x0c]+{re.escape(model)}[ \t\n\r\x0c]*\{{", stripped, re.ASCII))
    require(len(matches) == 1, f"expected one model {model}")
    match = matches[0]
    m_end = _find_matching(stripped, match.end() - 1, "{", "}")
    model_block = _canonical_ws(stripped[match.start():m_end + 1])
    model_body = stripped[match.end():m_end]
    init_binding = _extract_model_binding(model_body, model, "init")
    next_binding = _extract_model_binding(model_body, model, "next")
    require(init_binding == "init" and next_binding == "next",
            f"{model}: init and next bindings must reference State::init and State::next")
    obligations = set()
    for field in ("invariants", "inductive", "step_properties"):
        for fm in re.finditer(rf"\b{field}[ \t\n\r\x0c]*=[ \t\n\r\x0c]*\[([^\]]*)\]", model_body, re.ASCII):
            for raw in fm.group(1).split(","):
                item = _trim_ascii_ws(raw)
                if not item:
                    continue
                require(re.fullmatch(r"State::[A-Za-z_][A-Za-z0-9_]*", item, re.ASCII),
                        f"{model}: invalid obligation {item}")
                obligations.add(item)
    require(bool(obligations), f"{model}: no declared obligations")
    fns = _extract_spock_items(stripped, "fn", model)
    raw_actions = _extract_spock_items(stripped, "action", model)
    require(init_binding in raw_actions and next_binding in raw_actions,
            f"{model}: missing init or next action")
    require(bool(_peel_spock_wrappers(raw_actions[init_binding][1])), f"{model}: empty init action body")
    require(not _is_trivial_spock_next(raw_actions[next_binding][1]),
            f"{model}: trivial or empty next action body")
    statements = {}
    for obl in sorted(obligations):
        fn_name = obl.split("::", 1)[1]
        require(fn_name in fns, f"{model}: missing obligation fn {obl}")
        full, body = fns[fn_name]
        require(not _is_trivial_spock_body(body), f"{model}: trivial obligation body for {obl}")
        statements[obl] = sha(full.encode())
    actions = {name: sha(full.encode()) for name, (full, _) in sorted(raw_actions.items())}
    helpers = {name: sha(full.encode()) for name, (full, _) in sorted(fns.items())}
    source_sha = sha(_canonical_ws(stripped).encode())
    spec_sha = fingerprint({"actions": actions, "helpers": helpers,
                            "model_sha256": sha(model_block.encode()),
                            "obligations": statements, "source_sha256": source_sha})
    return {"model": model, "obligation_statements": statements, "specification_sha256": spec_sha}


def spock_obligation_contracts(check, unit, pins, source=None):
    require(check.get("admission_sha256") == admission_digest("spock"),
            f"{unit}: obsolete Spock admission code")
    require(check.get("kind") == "spock-prove" and check.get("model") == pins["model"],
            f"{unit}: mismatched Spock model")
    if source is None:
        source = (ROOT / check["dir"] / (check["spec"] + ".spock")).read_text()
    extracted = extract_spock_obligations(source, pins["model"])
    require(extracted == pins, f"{unit}: Spock source obligations drifted from pins")
    require(check.get("obligation_statements") == pins["obligation_statements"]
            and check.get("specification_sha256") == pins["specification_sha256"],
            f"{unit}: unbound Spock obligation statements")
    return {"obligation_statements": check["obligation_statements"],
            "specification_sha256": check["specification_sha256"]}


def read(path):
    def unique(pairs):
        obj = dict(pairs)
        require(len(pairs) == len(obj), f"{path}: duplicate field")
        return obj
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def digest(path):
    return sha(path.read_bytes())


def check_binding(engine, revision):
    binding = engine["binding"]
    def git(ref):
        return subprocess.check_output(["git", "rev-parse", ref], cwd=ROOT, text=True).strip()
    require(engine["format"] == "norn/engine-assurance@1" and engine["structural_ok"] is True
            and not engine["review"]["findings"], "inventory failed or changed format")
    require(binding["revision"] == revision == git("HEAD") and binding["tree"] == git("HEAD^{tree}"),
            "source revision or tree changed")
    require(binding["dirty_paths"] == 0 and not subprocess.check_output(
        ["git", "status", "--porcelain", "--untracked-files=normal"], cwd=ROOT), "dirty source tree")
    laws = engine["required_for_each_journey"]
    required = set().union(*(row["requires"] for row in engine["review"]["policy"]["laws"].values()))
    require(len(laws) == len(required) and set(laws) == required
            and binding["inputs_sha256"] == fingerprint([binding["tree"], {}, laws]),
            "missing journey obligation or stale binding")
    sources = {"verification/assurance/" + name + ".lean" for name in
               ("Audit", "Semantics", "Interfaces", "Rules", "Specification")}
    sources.update((impact.REVIEW, impact.LINKS, str(POLICY.relative_to(ROOT))))
    require(sources == engine["review"]["requirements_sha256"].keys(), "missing or unknown statement input")
    for path, expected in engine["review"]["requirements_sha256"].items():
        require(digest(ROOT / path) == expected, f"requirements changed at {path}")
    require(engine.get("release_composition") == "per-journey-v1", "unsupported journey proof composition")
    require(engine["release_ready"] is False, "local evidence cannot establish whole-engine correspondence")


def fingerprint(value):
    return sha(json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode())


def check_network(review, layers, interfaces):
    network = review["network"]
    domains, links = network["domains"], network["links"]
    require(domains.keys() == layers.keys() and links.keys() == interfaces["links"].keys(),
            "missing domain or handoff")
    semantics = [digest(ROOT / "verification/assurance" / file)
                 for file in ("Interfaces.lean", "Semantics.lean")]
    for name, spec in interfaces["links"].items():
        left, right = name.split("->")
        terms = {key: sorted(value) if isinstance(value, list) else value for key, value in spec.items()}
        require(left != right and terms["handoff"].strip()
                and set() < set(terms["provides"]) <= set(layers[left]["laws"])
                and set() < set(terms["consumed_by"]) <= set(layers[right]["laws"]), f"empty or unknown law at {name}")
        require(links[name] == {"provider": left, "consumer": right, "terms": terms,
                               "contract_sha256": fingerprint([name, terms, semantics]),
                               "status": "unknown"}, f"handoff drift or unsupported proof at {name}")
    owners = interfaces["owners"]
    paths = {name: set(layer["sources"]) for name, layer in layers.items()}
    for owner, path in impact.proof_owners(interfaces, layers):
        for endpoint in owner.split("->"):
            paths[endpoint].add(path)
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True)
    for path in files.split("\0"):
        if name := impact.owner(owners, path):
            paths[name].add(path)
    for name, layer in layers.items():
        units = {unit: review["units"][unit] for unit in layer["units"]}
        for unit in units.values():
            paths[name].update(unit["inputs"])
        inputs = {path: digest(ROOT / path) for path in paths[name]}
        incident = {edge: link["contract_sha256"] for edge, link in links.items()
                    if name in (link["provider"], link["consumer"])}
        require(incident and all(f"{other}->{name}" in incident for other in layer["requires"]),
                f"isolated prerequisite at {name}")
        public = [name, sorted(layer["laws"]), sorted(layer["requires"]), incident]
        require(domains[name] == {"inputs": inputs, "implementation_sha256": fingerprint([name, inputs, units, layer.get("callers", {})]),
                                  "contract_sha256": fingerprint(public)}, f"stale domain keys at {name}")
    spec = review["contracts"]
    keys = {}
    for name, feature in spec["features"].items():
        profiles = {key: spec["profiles"][key] for key in feature["profiles"]}
        inputs = {domain: [domains[domain]["implementation_sha256"], domains[domain]["contract_sha256"]]
                  for domain in impact.feature_domains(feature, layers)}
        keys[name] = fingerprint([name, feature, profiles, spec["observers"], inputs])
    require(network["feature_evidence_sha256"] == keys, "feature evidence bound to wrong domain or contract")
    return network


def check_locality(contracts, interfaces, features):
    cases = {
        "Booking": ({"commit"}, set()),
        "Checkpoint": ({"durable"}, set()),
        "Frontier": ({"simulation"}, set()),
        "Shortest": ({"checker"}, set()),
        "StorageLink": ({"durable", "authority", "delivery"}, {"durable->authority", "authority->delivery"}),
        "Subscription": ({"authority", "delivery"}, {"authority->delivery"}),
    }
    for module, (domains, links) in cases.items():
        path = f"verification/assurance/{module}.lean"
        source = (ROOT / path).read_text()
        body, changes = re.subn(r"(?m)(^theorem [^\n]+(?:\n [^\n]*)*? := by\n)", r"\1  skip\n", source, count=1)
        require(changes == 1, f"{module}: missing locality fixture")
        def edited(after, public):
            plan = {"boundary_changes": [path] if public else [], "base": "fixture"}
            return impact.incremental(plan, contracts, interfaces, contracts, interfaces, set(), features, {path},
                                      lambda _base, _path: (source, after))
        affected = {feature for feature, edges in features.items() if links.intersection(edges)}
        private = edited(body, False)
        require(private == (domains, links, affected), f"{module}: incorrect private proof impact")
        if module == "Booking":
            refreshed = impact.refresh_features(contracts, private[0], private[2])
            require("action" in refreshed and "health" not in refreshed and not private[2],
                    "private commit proof must refresh dependent evidence without changing feature proofs")
        weakened = source.replace("theorem ", "theorem replaced_", 1)
        reject(lambda: edited(weakened, False), f"{module}: declaration treated as private")
        adjacent = {edge for edge in interfaces["links"] if domains.intersection(edge.split("->"))}
        endpoints = {endpoint for edge in adjacent for endpoint in edge.split("->")}
        dependent = {feature for feature, edges in features.items() if adjacent.intersection(edges)}
        require(edited(weakened, True) == (endpoints, adjacent, dependent), f"{module}: missed public change")


def check_clients(surfaces):
    def operations(filename):
        paths = read(ROOT / "sdks/openapi" / filename)["paths"]
        operations, commits = {}, set()
        for path, methods in paths.items():
            for method, operation in methods.items():
                if method in {"parameters", "description", "servers", "summary", "x-norn-commits"}:
                    continue
                route = method.upper() + " " + path
                require(route not in operations and operation["operationId"] not in operations.values(),
                        f"duplicate operation at {route}")
                operations[route] = operation["operationId"]
            commits.update(method.upper() + " " + path for method in methods["x-norn-commits"])
        require(operations and commits <= operations.keys(), f"invalid client effect inventory in {filename}")
        return operations, sorted(commits)

    current, writes = operations("norn-api.openapi.json")
    archived, retired_writes = operations("norn-api.legacy.openapi.json")
    require(current == surfaces["client"] and writes == surfaces["committing_operations"]
            and archived == surfaces["legacy_client"] and retired_writes == surfaces["legacy_committing_operations"],
            "stale or crossed current and archived clients")
    entries = {entry: path for entry, path in surfaces["entries"].items() if entry.startswith("sdk ")}
    require(entries == {"sdk " + name: "packages/norn-sdk/src/generated/norn-api.ts" for name in current.values()},
            "active SDK coverage differs from the current generated operations")
    shared = current.items() & archived.items()
    return {
        "evidence": "structural", "behavior": "unknown",
        "current": len(current), "archived": len(archived), "shared_route_and_operation": len(shared),
        "current_only": sorted(name for _, name in current.items() - shared),
        "archived_only": sorted(name for _, name in archived.items() - shared),
    }


def _check_disjoint_layer_units(layers):
    seen = set()
    for layer in layers.values():
        for unit_id in layer["units"]:
            require(unit_id not in seen, f"proof unit {unit_id} is declared in multiple layers")
            seen.add(unit_id)


def _unit_has_dispatch_caller(layer, unit_id, dispatch_chain):
    dispatch_files = {site.partition("::")[0] for site in dispatch_chain if "::" in site}
    for binding, sites in layer.get("callers", {}).items():
        bound_unit, sep, _ = binding.partition("#")
        if sep and bound_unit == unit_id:
            if any(site.partition("::")[0] in dispatch_files for site in sites if "::" in site):
                return True
    return False


def _certificate_index(contracts, layers, feature_links, network, required_laws, scopes=None):
    _check_disjoint_layer_units(layers)
    certs = {}
    for cert_id, cert in contracts.get("journey_certificates", {}).items():
        feature = cert.get("feature")
        entry = cert.get("entry")
        profile = cert.get("profile")
        require(feature in contracts["features"], f"{cert_id}: unknown feature")
        spec = contracts["features"][feature]
        require(entry in spec["entries"] and profile in spec["profiles"],
                f"{cert_id}: unbound entry or profile")
        require(bool(cert.get("scope", "").strip()) and cert.get("observers")
                and set(cert["observers"]) <= set(contracts["observers"]),
                f"{cert_id}: invalid observers or scope")
        closure = impact.feature_domains(spec, layers)
        active_layers = set(cert.get("active_layers", ()))
        active_links = set(cert.get("active_links", ()))
        require(bool(active_layers) and active_layers <= closure,
                f"{cert_id}: invalid active_layers")
        healthz_narrow = (
            feature == "health" and entry == "GET /healthz PublicHealth Reads"
            and profile == "cell" and active_layers == {"delivery"} and not active_links
        )
        require(active_layers == closure or healthz_narrow,
                f"{cert_id}: narrowed active_layers lack verified short-circuit")
        expected_links = {
            edge for edge in network["links"]
            if set(edge.split("->")) <= active_layers
        }
        require(active_links <= set(feature_links[feature]) and active_links == expected_links,
                f"{cert_id}: active_links must equal all declared handoffs between active_layers")
        require(set(cert.get("required_laws", ())) == set(required_laws),
                f"{cert_id}: incomplete required_laws")
        dispatch_chain = cert.get("dispatch_chain", ())
        require(bool(dispatch_chain), f"{cert_id}: missing dispatch_chain")
        for site in dispatch_chain:
            path, sep, symbol = site.partition("::")
            require(bool(sep) and bool(symbol), f"{cert_id}: malformed dispatch site {site}")
            require(any(path in network["domains"][layer]["inputs"] for layer in active_layers),
                    f"{cert_id}: dispatch path {path} absent from active_layers")
            functions = network.get("production_functions", {}).get(path)
            require(isinstance(functions, list) and functions.count(symbol) == 1,
                    f"{cert_id}: missing or ambiguous dispatch symbol {site}")
        for unit_id in cert.get("proof_units", ()):
            require(
                any(
                    unit_id in layers[layer]["units"]
                    and _unit_has_dispatch_caller(layers[layer], unit_id, dispatch_chain)
                    for layer in active_layers
                ),
                f"{cert_id}: proof unit {unit_id} lacks an active-layer caller in dispatch_chain",
            )
            if scopes is not None:
                require(unit_id in scopes and scopes[unit_id]["kind"] == "implementation-contract",
                        f"{cert_id}: non-implementation unit {unit_id} cannot certify a journey")
        for observer in cert["observers"]:
            key = (feature, entry, profile, observer)
            require(key not in certs, f"{cert_id}: duplicate journey certificate for {key}")
            certs[key] = cert
    return certs


def _expected_certified_row(cert, engine, layers, network, units):
    _check_disjoint_layer_units(layers)
    active_layers = set(cert["active_layers"])
    dispatch_chain = cert.get("dispatch_chain", ())
    expected_links = {
        edge for edge in network["links"]
        if set(edge.split("->")) <= active_layers
    }
    require(set(cert["active_links"]) == expected_links,
            "certificate active_links must equal all declared handoffs between active_layers")
    unproved_links = sorted(
        edge for edge in expected_links
        if network["links"][edge]["status"] != "checked-proof"
    )
    active_open = sorted(layer for layer in active_layers if layers[layer]["gap"])
    if units is None:
        return active_open, unproved_links, None
    proof_units = cert.get("proof_units", ())
    for unit_id in proof_units:
        require(unit_id in units and units[unit_id]["scope"] == "implementation-contract",
                f"non-implementation certificate proof unit {unit_id}")
        require(
            any(
                unit_id in layers[layer]["units"]
                and _unit_has_dispatch_caller(layers[layer], unit_id, dispatch_chain)
                for layer in active_layers
            ),
            f"certificate proof unit {unit_id} lacks an active-layer caller in dispatch_chain",
        )
    all_units_fresh = all(units[unit_id]["evidence"] == "checked-proof" for unit_id in proof_units)
    unclosed_layers = sorted(
        layer for layer in active_layers
        if layers[layer]["gap"] or not any(
            unit_id in layers[layer]["units"]
            and _unit_has_dispatch_caller(layers[layer], unit_id, dispatch_chain)
            and units[unit_id]["evidence"] == "checked-proof"
            for unit_id in proof_units
        )
    )
    if (engine["structural_ok"] and engine["binding"]["dirty_paths"] == 0
            and not unproved_links and bool(proof_units) and all_units_fresh
            and not unclosed_layers):
        return [], [], "checked-proof"
    status = (
        "awaiting-composition"
        if (not unproved_links and (not proof_units or (
            all_units_fresh and engine["structural_ok"] and engine["binding"]["dirty_paths"] == 0
        )))
        else "unknown"
    )
    return unclosed_layers, unproved_links, status


def check_journeys(engine, units=None):
    contracts = impact.normalized(tomllib.loads((ROOT / impact.SPEC).read_text()))
    require(contracts == engine["review"]["contracts"], "review does not match the declared contract")
    layers = contracts["layers"]
    interfaces = impact.normalized(tomllib.loads((ROOT / impact.LINKS).read_text()))
    network = engine["review"]["network"]
    feature_links = {}
    expected = {}
    for feature, spec in contracts["features"].items():
        closure = impact.feature_domains(spec, layers)
        feature_links[feature] = sorted(edge for edge in interfaces["links"] if set(edge.split("->")) <= closure)
        for dimensions in itertools.product(spec["entries"], spec["profiles"], contracts["observers"]):
            expected[feature, *dimensions] = closure
    require(feature_links == network["feature_links"] and set(interfaces["links"]) ==
            set(itertools.chain.from_iterable(feature_links.values())), "unused or omitted handoff")
    require(expected and len(expected) == len(engine["journeys"]), "missing or duplicate journey")
    certs = _certificate_index(contracts, layers, feature_links, network,
                               engine["required_for_each_journey"], engine["review"]["units"])
    for row in engine["journeys"]:
        key = tuple(row[name] for name in ("feature", "entry", "profile", "observer"))
        required = expected.pop(key, None)
        require(required and sorted(required) == row["layers"], f"unbound layer at {key}")
        cert = certs.get(key)
        if cert is None:
            require(row["open_layers"] == row["layers"]
                    and row["open_links"] == feature_links[key[0]]
                    and row["status"] == "unknown", f"unbound layer or claim at {key}")
            continue
        active_open, unproved_links, expected_status = _expected_certified_row(
            cert, engine, layers, network, units
        )
        if expected_status is not None:
            require(row["open_layers"] == active_open
                    and row["open_links"] == unproved_links
                    and row["status"] == expected_status,
                    f"certified journey claim mismatch at {key}")
        else:
            if row["status"] == "checked-proof":
                require(bool(cert.get("proof_units")) and not unproved_links and not active_open
                        and all(any(u in layers[l]["units"] for u in cert.get("proof_units", ()))
                                for l in cert["active_layers"])
                        and row["open_layers"] == [] and row["open_links"] == [],
                        f"unearned certified promotion at {key}")
            elif row["status"] == "awaiting-composition":
                require(not unproved_links and row["open_links"] == []
                        and bool(row["open_layers"])
                        and set(active_open) <= set(row["open_layers"]) <= set(cert["active_layers"]),
                        f"misclassified awaiting-composition at {key}")
            else:
                require(row["status"] == "unknown"
                        and set(active_open) <= set(row["open_layers"]) <= set(cert["active_layers"])
                        and row["open_links"] == unproved_links,
                        f"malformed certified journey at {key}")
    require(not expected, "missing observer")
    open_edges = {f"unproved handoff {edge}" for edge in interfaces["links"]}
    open_edges.update(f"{name}: {layer['gap']}" for name, layer in layers.items() if layer["gap"])
    require(open_edges <= set(engine["unresolved"]), "unreported proof gap")
    return layers, interfaces


def admission_digest(backend="verus"):
    return replay_keys.admission_digest(backend)


def named_contracts(check, unit, pins):
    require(check.get("admission_sha256") == admission_digest("verus"), f"{unit}: obsolete verifier admission code")
    items = check.get("obligations")
    require(check["module"] == unit and isinstance(items, list) and items and
            {"--no-cheating", "-Zcrate-attr=verus::untrusted", "--output-json", "--time"} <= set(check["flags"]),
            f"{unit}: missing named contracts or verifier settings")
    executables, theorems = {}, {}
    for item in items:
        function = item["function"]
        mode = item.get("mode")
        require(mode in {"exec", "proof"} and function and function not in executables and function not in theorems,
                f"{unit}: ambiguous or unknown query for {function}")
        key = ("proof:" if mode == "proof" else "") + function
        require(key in pins, f"{unit}: unregistered {key}")
        raw = pins[key] if mode == "proof" else f"verus_spec({pins[key]})"
        require("".join(item["contract"].split()) == "".join(raw.split())
                and item["contract_sha256"] == sha(item["contract"].encode()),
                f"{unit}: unbound contract for {key}")
        if mode == "proof":
            require(re.match(r"^proof\s+fn\s+" + re.escape(function) + r"\b", item["contract"]),
                    f"{unit}: theorem identity differs from statement")
            theorems[function] = item["contract_sha256"]
        else:
            executables[function] = item["contract_sha256"]
    require(executables and set(executables) | {"proof:" + name for name in theorems}
            | {"@specification"} == pins.keys(), f"{unit}: incomplete named contracts")
    require(re.fullmatch(r"[a-f0-9]{64}", check.get("specification_sha256", ""))
            and check["specification_sha256"] == pins["@specification"],
            f"{unit}: missing or changed specification digest")
    return {"executable_contracts": executables, "theorem_statements": theorems,
            "specification_sha256": check["specification_sha256"]}


def bind_callers(review, units):
    declarations = {path: {} for path, unit in units.items() if unit["scope"] == "implementation-contract"}
    for domain, layer in review["contracts"]["layers"].items():
        for binding, callers in layer.get("callers", {}).items():
            path, _, symbol = binding.partition("#")
            require(path in declarations and path in layer["units"] and symbol not in declarations[path]
                    and symbol in units[path]["executable_contracts"] and callers and callers == sorted(set(callers)),
                    f"{domain}: invalid call target {binding}")
            for site in callers:
                source, _, caller = site.partition("::")
                require(source in layer["sources"] and source != path and caller
                        and review["network"]["domains"][domain]["inputs"].get(source) == digest(ROOT / source),
                        f"{binding}: unbound caller {site}")
            declarations[path][symbol] = callers
    require(review.get("production_calls") == declarations, "production calls differ from declared anchors")
    bound = dict(units)
    for path, entries in declarations.items():
        local = units[path]
        bound[path] = {**local, "direct_callers": entries,
                       "without_direct_caller": sorted(local["executable_contracts"].keys() - entries.keys()),
                       "caller_evidence": "structural" if entries else "unknown",
                       "runtime_reachability": "unknown"}
    return bound


def product_theorems(units):
    registry = ROOT / "registry/features"
    result = {}
    for domain in read(registry / "schema.json")["$defs"]["domain"]["enum"]:
        require(re.fullmatch(r"[a-z-]+", domain), "invalid product domain")
        for feature in read(registry / (domain + ".json"))["features"]:
            refs = [row.removeprefix("theorem:") for row in feature["invariants"] if row.startswith("theorem:")]
            require(refs or feature["evidenceTier"] != "checked-proof", "product proof has no theorem")
            if not refs:
                continue
            name = feature["id"]
            require(name not in result and feature.get("evidenceScope", "").strip(), "ambiguous product theorem scope")
            references = {}
            for ref in refs:
                module, _, symbol = ref.partition("#")
                unit = units.get(module, {})
                require(ref not in references and symbol in unit.get("theorem_statements", {}),
                        f"{name}: no unique theorem verification for {ref}")
                references[ref] = {"statement_sha256": unit["theorem_statements"][symbol],
                                   "evidence": unit["evidence"], "unit_key": unit["key"],
                                   "module_caller": unit["caller_evidence"], "runtime_reachability": "unknown"}
            result[name] = {"scope": feature["evidenceScope"], "theorems": references,
                            "whole_feature_correspondence": "unknown"}
    return result


def check_units(binding, scopes, reports):
    pins = impact.parse_obligations((ROOT / impact.OBLIGATIONS).read_text())
    require(pins.keys() == {name for name, scope in scopes.items() if scope["kind"] == "implementation-contract"},
            "Verus module inventory differs from named proof obligations")
    spock_pins = read(ROOT / SPOCK_OBLIGATIONS)
    require(spock_pins.keys() == {name for name, scope in scopes.items() if scope["kind"] == "protocol-model"},
            "Spock model inventory differs from pinned Spock obligations")
    results = {}
    for backend, replay in reports.items():
        require(replay["binding"] == binding and replay["ok"] is True, f"stale or failed {backend}")
        require(bool(replay["units"]), f"empty {backend} replay")
        replay_keys.validate(replay, scopes, backend)
        expected_admission = admission_digest(backend)
        for unit in replay["units"]:
            name = unit["id"]
            require(name in scopes and name not in results and unit["failure"] is None
                    and unit["outcome"] in {"proved", "cached"} and re.fullmatch("[0-9a-f]{64}", unit["key"]),
                    f"missing, repeated or failed proof unit {name}")
            kind = scopes[name]["kind"]
            require((backend == "verus") == (kind == "implementation-contract"), f"wrong prover for {name}")
            require(scopes[name]["check"].get("admission_sha256") == expected_admission,
                    f"{name}: obsolete {backend} verifier admission code")
            evidence = "cached-verdict" if unit["outcome"] == "cached" else (
                "sampled" if kind == "trace-or-script" else "checked-proof")
            results[name] = {"scope": kind, "evidence": evidence, "key": unit["key"]}
            if backend == "verus":
                results[name].update(named_contracts(scopes[name]["check"], name, pins[name]))
            elif kind == "protocol-model":
                results[name].update(spock_obligation_contracts(scopes[name]["check"], name, spock_pins[name]))
    require(results.keys() == scopes.keys(), "partial replay")
    return results


def check_lean(lean, policy):
    require(lean["status"] == "passed" and lean["implementation_correspondence"] == "unknown"
            and lean["axiom_parser_fixtures"] == "passed" and not lean["errors"] and not lean["warnings"]
            and not lean["proof_holes"] and not lean["unexpected_axioms"]
            and not lean["missing_declarations"] and not lean["custom_axiom_declarations"], "unsafe model replay")
    require(lean["required_laws"].keys() == policy["laws"].keys()
            and lean["policy_sha256"] == digest(POLICY), "different goals")
    require(lean["input_sha256"] == snapshot.capture(ROOT), "stale proof inputs")
    require(lean.get("upstream") == upstream.expected() and all(
        row["consumer"] in lean["checked_declarations"] and row["consumer"] in lean["dependencies"]
        for row in lean["upstream"]["direct_uses"] + lean["upstream"]["local_uses"]
    ) and all(row["constant"] in lean["checked_declarations"] and row["constant"] in lean["dependencies"]
              for row in lean["upstream"]["local_uses"]), "missing or changed compiled proof dependencies")
    require("leanprover/lean4:v" + lean["lean"] == (ROOT / "verification/kernel-l1/lean-toolchain").read_text().strip(),
            "wrong Lean toolchain")
    for name in snapshot.LEAN:
        file = name + ".lean"
        require(lean["source_sha256"].get(file) == digest(ROOT / "verification/assurance" / file),
                f"{file} changed after replay")
    require(lean["artifact_set_file_sha256"] == digest(ROOT / "crates/norn-checker/tests/fixtures/v2/treasury.json"),
            "stale graph proof")
    fixture = ROOT / "crates/norn-checker/tests/fixtures/v2/treasury.json"
    require(lean["source_sha256"]["Inputs.lean"] == sha(inputs.extract(fixture.read_bytes()).encode()),
            "stale graph translation")
    require(lean["treasury_ir_controls"] == treasury.controls(fixture.read_bytes())
            and len(lean["treasury_ir_controls"]) == 9, "stale treasury inputs or controls")
    model = ROOT / "verification/assurance/CashShift.lean"
    require(lean["cash_model_controls"] == cash_controls.mutants(model.read_text())
            and len(lean["cash_model_controls"]) == 4
            and all(row["evidence"] == "checked-counterexample" and len(row["witnesses"]) == 2
                    for row in lean["cash_model_controls"].values()), "incomplete cash model controls")
    compiled, scan = version_scan.analyze(ROOT)
    sources = {name: (ROOT / "verification/assurance" / (name + ".lean")).read_bytes()
               for name in snapshot.LEAN}
    sources.update(Inputs=inputs.extract(fixture.read_bytes()).encode(), VersionScanSource=compiled.encode())
    require(lean["modules"] == modules.manifest(sources, lean["lean"]), "stale proof dependencies")
    require(lean["version_scan"] == scan and len(scan["rejected_sources"]) == 6 and
            lean["source_sha256"]["VersionScanSource.lean"] == scan["translated_sha256"] == sha(compiled.encode()),
            "stale version scan or omitted control")
    challenges = {
        "admission-soundness": ("AdmissionSoundness", "malformed_admission_breaks_soundness"),
        "execution-refinement": ("ExecutionRefinement", "lost_write_breaks_execution_refinement"),
        "information-flow": ("ObserverNoninterference", "balance_disclosure_breaks_noninterference"),
        "feature-completeness": ("FeatureCompleteness", "missing_client_breaks_feature_completeness"),
        "progress": ("AcceptedProgress", "lost_delivery_breaks_fair_progress"),
    }
    for law, definition in policy["laws"].items():
        checked = lean["required_laws"][law]
        goal, fault = challenges[law]
        counterexample = "Norn.Assurance.Counterexamples." + fault
        require(checked["goal"] == goal and checked["counterexample"] == fault
                and counterexample in lean["checked_declarations"] and counterexample in lean["dependencies"],
                f"missing counterexample to {law}")
        target = "Norn.Assurance." + definition["theorem"]
        require(checked["theorem"] == definition["theorem"] and checked["rejected_substitution"] is True
                and target in lean["checked_declarations"] and target in lean["dependencies"], f"unbound theorem for {law}")
    for declaration in (
        "Capacity.mem_frontier_iff", "Capacity.tied_scores_preserve_membership",
        "Capacity.frontier_cover", "Capacity.returned_is_nondominated", "Capacity.excluded_has_returned_dominator",
        "Booking.resolution_conserves_initial_hold", "Booking.run_within_capacity",
        "Booking.partial_post_stays_pending", "Booking.partial_void_stays_pending",
        "Booking.terminal_stays_terminal", "Booking.terminal_step_unchanged", "Booking.expiry_finishes_fair_run", "Booking.nonvacuous_fair_expiry",
        "Cash.treasury_five_promises", "Cash.unmodified_treasury_refuses_release",
        "Cash.absent_grant_fails_closed", "Cash.exact_release_identifies_balance", "Cash.recorded_only_once",
        "compose_engine", "connect_domains", "replace_private_implementation",
        "adaptive_implementation_replacement", "Persistence.checkpoint_implements_storage",
        "Persistence.checkpoint_replaces_journal", "Persistence.dropped_acknowledged_write_makes_later_read_refused",
        "Persistence.compact_every_write_preserves_read_but_lost_write_is_observable",
        "Persistence.storage_policy_compatible", "Persistence.journal_preserves_authorized_history",
        "Persistence.journal_noninterference", "Persistence.dropping_marking_check_changes_result",
        "Persistence.successful_revocation_prevents_old_epoch_disclosure",
        "Persistence.rollback_would_restore_old_authority_without_epoch_guard",
        "Persistence.publication_cannot_roll_back_revocation_epoch",
        "Persistence.fresh_authority_remains_available_after_revocation",
        "Graph.terminal_verdict_iff_nonempty_path", "Graph.negative_verdict_iff_no_nonempty_path",
        "Graph.unreachable_is_exact_complement", "Graph.returned_terminal_witness_is_shortest",
        "Graph.RankAnalysis.positive_is_path", "Graph.RankAnalysis.no_terminal_path_is_exact",
        "Graph.RankAnalysis.positive_has_path_of_rank", "Graph.RankAnalysis.terminal_rank_gives_shortest_witness",
        "Subscription.every_history_isolated", "Subscription.availability_after_any_history",
        "Subscription.reauthorization_after_revocation_is_fresh",
        "Subscription.reauthorization_after_disconnect_is_fresh",
        "Subscription.omitting_only_identifier_match_leaks_stale_frame",
        "Delivery.no_old_values_after_revocation",
        "Delivery.revoked_observations_independent_of_stored_and_inflight_values",
        "Delivery.authorized_subscription_receives_value",
        "Probes.version_scan_probe_optimal", "Probes.version_scan_exact_cost",
        "Probes.all_matching_requires_every_probe", "Probes.repeated_key_can_save_a_probe",
    ):
        theorem = "Norn.Assurance." + declaration
        require(theorem in lean["checked_declarations"] and theorem in lean["dependencies"],
                f"missing model theorem {theorem}")


def check_controls(controls, units):
    require(controls["policy_sha256"] == digest(POLICY), "stale negative controls")
    require(set(BRIDGES) == {"grid", "fields", "search", "versions"} and controls["handoffs"] == {
        key: bridge_material(key)[0] for key in BRIDGES}, "missing or stale handoff proof")
    require(set(LOCAL_COMPOSITIONS) == {"catalogue", "overflow", "booking"} and controls.get("local_compositions") == {
        key: bridge_material(key)[0] for key in LOCAL_COMPOSITIONS}, "missing or stale domain composition")
    require(controls["modules"].keys() == {item[2] for item in CONTROLS}, "unbound mutation input")
    require(len(CONTROLS) == len(controls["controls"])
            and set(controls["controls"]) == {item[0] for item in CONTROLS}, "missing or duplicated negative control")
    markings = units["crates/norn-cell/src/marking_evidence.rs"]
    require("slot_count_after" in markings["executable_contracts"]
            and {"slot_edit_preserves_complete_read", "complete_read_iff_exact_revision_and_count"}
            <= markings["theorem_statements"].keys(), "missing link between slot edits and the reader")
    disclosure = units["crates/norn-api/src/privacy/row_visibility.rs"]
    caller = units["crates/norn-api/src/privacy/read_binding.rs"]
    require({"mapped_read_matches", "policy_read_matches", "scoped_read_matches",
             "same_scope_fields", "same_optional_text", "read_capability_name", "retained_authority_matches"}
            <= caller["executable_contracts"].keys()
            and "capabilities_do_not_alias" in caller["theorem_statements"], "unbound caller or capability")
    require({"disclose", "disclose_reversed_rows", "disclose_matching_rows", "bind_row"}
            <= disclosure["executable_contracts"].keys()
            and "public_rows_are_exactly_the_permitted_history" in disclosure["theorem_statements"],
            "unbound disclosure transition or history theorem")
    projection = units["crates/norn-api/src/privacy/projection_core.rs"]
    require({"project_field", "project_fields", "select_strongest", "apply_mask", "reveal_permitted"}
            <= projection["executable_contracts"].keys()
            and {"select_strongest_exact_iff", "raw_release_exact_iff", "withheld_exact_iff",
                 "revealable_exact_iff", "adding_markings_preserves_denials_and_mask_rank",
                 "changing_concealed_values_preserves_projected_fields",
                 "secret_value_independent_when_non_value_masked"}
            <= projection["theorem_statements"].keys(), "missing field masking or release theorem")
    replay = units["crates/norn-kernel/src/action_commit/v2_replay_core.rs"]
    require({"claim_delta_bound", "same_call_identity", "decide_v2_replay", "same_authorized_call",
             "reusable_source_version", "check_publication_sources"}
            <= replay["executable_contracts"].keys()
            and {"unbound_delta_always_refuses", "fresh_iff_bound_and_empty_slot",
                 "replayed_binds_same_delta_and_identity", "different_identity_refuses_replay",
                 "publication_requires_every_current_source", "published_request_replays_its_record"}
            <= replay["theorem_statements"].keys(), "unbound V2 replay decision")
    counter = units[COUNTER]
    history = units[HISTORY]
    cas = units[CAS]
    require({"canonical_fact", "rooted_chain", "check_parent_compatibility", "walk_ancestry"}
            <= counter["executable_contracts"].keys()
            and {"shared_ancestor_has_one_root", "complete_catalog_paths_never_repeat",
                 "strictly_ordered_implies_unique_definitions", "defined_paths_share_definitions",
                 "retained_ancestry_stays_in_candidate", "retained_type_keeps_root",
                 "catalog_path_is_bounded", "catalog_path_is_unique",
                 "walked_levels_are_complete", "same_catalog_paths_share_definitions"}
            <= counter["theorem_statements"].keys()
            and {"storage_root", "decode_high_water"} <= history["executable_contracts"].keys()
            and "compare_version" in cas["executable_contracts"]
            and "cas_safe" in cas["theorem_statements"],
            "unbound counter identity or version comparison theorem")
    revisions = units["crates/norn-cell/src/search/revision_core.rs"]
    visibility = units["crates/norn-cell/src/search/visibility_core.rs"]
    require("selects_live_revision" in revisions["executable_contracts"]
            and {"latest_live_is_maximum", "scan_order_and_duplicate_entries_are_inert"}
            <= revisions["theorem_statements"].keys()
            and {"matches_document_binding", "include_bound_document"} <= visibility["executable_contracts"].keys()
            and "mismatched_binding_is_rejected" in visibility["theorem_statements"],
            "unbound search revision or authorization")
    graph = units["crates/norn-checker/src/feature_reachability/rank_core.rs"]
    require({"build_rank_targets", "validate_rank_targets", "validate_targets"} <= graph["executable_contracts"].keys()
            and "accepted_ranks_are_exact_shortest_distances" in graph["theorem_statements"],
            "unbound graph adapter or rank theorem")
    resolution = units[RESOLUTION]
    require({"decide", "finish", "reserve_deadline_valid", "leg_remaining_valid",
             "slice_remainder", "subtract_remaining"}
            <= resolution["executable_contracts"].keys()
            and {"one_successful_full_resolution_at_most",
                 "slice_remainder_conserves_and_bounds",
                 "booking_terminal_stays_terminal_and_unchanged",
                 "booking_partial_post_stays_open",
                 "booking_partial_void_stays_open",
                 "booking_fold_conserves",
                 "booking_fold_at_most_one_close",
                 "booking_fold_deadline_expiry_closes",
                 "booking_run_invariants",
                 "booking_expiry_finishes_fair_run",
                 "booking_nonvacuous_fair_expiry"}
            <= resolution["theorem_statements"].keys(),
            "unbound reservation decision or booking conservation theorem")
    for name, law, module, function, before, after in CONTROLS:
        source = (ROOT / module).read_bytes()
        mutant, _ = mutate(source.decode(), function, before, after)
        require(module in units and sha(source) == controls["modules"][module], f"{name}: wrong implementation")
        bound = units[module]["executable_contracts"]
        require(sum(symbol.split("::")[-1] == function for symbol in bound) == 1,
                f"{name}: no unique verified production contract")
        require(controls["controls"][name] == {
            "law": law, "module": module, "function": function, "mutant_sha256": sha(mutant.encode()),
            "failure": "postcondition",
        }, f"{name}: wrong failure or contract")


def domain_compositions(controls, units, interfaces, network):
    exercised, output = {}, {}
    for key, result in controls["local_compositions"].items():
        domain = result["link"]
        require(domain in network["domains"] and result["open_steps"], f"{key}: incomplete domain scope")
        sources = network["domains"][domain]["inputs"]
        inputs = result["inputs_sha256"]
        require(all(sources.get(path) == digest(ROOT / path) == expected for path, expected in inputs.items()),
                f"{key}: implementation or harness absent from {domain}")
        harnesses = {path for path in inputs if path.startswith("verification/engine/")}
        exercised.setdefault(domain, set()).update(harnesses)
        production = inputs.keys() - harnesses
        require(LOCAL_COMPOSITIONS[key].path in harnesses and production
                and all(path in units and units[path]["scope"] == "implementation-contract"
                        and units[path]["executable_contracts"] and units[path]["direct_callers"]
                        for path in production),
                f"{key}: missing local implementation contracts")
        output[key] = {**result, "model": "checked-proof", "implementation_correspondence": "structural",
                       "production_units": {path: units[path]["key"] for path in sorted(production)}}
    declared = {name: {file for file in files if file.endswith(".rs")}
                for name, files in interfaces["proof_inputs"].items() if "->" not in name}
    require(exercised == {name: paths for name, paths in declared.items() if paths},
            "local compositions differ from the interface inventory")
    return output


def partial_handoffs(controls, units, interfaces, network):
    bound = {edge: {path for path in paths if path.endswith(".rs")}
             for edge, paths in interfaces["proof_inputs"].items() if "->" in edge}
    exercised = {}
    output = {}
    for key, bridge in controls["handoffs"].items():
        link = bridge["link"]
        require(link in network["links"] and bridge["open_steps"] and bridge["assumptions"],
                f"{key}: incomplete handoff scope")
        detail = network["links"][link]
        inputs = bridge["inputs_sha256"]
        harnesses = {path for path in inputs if path.startswith("verification/engine/")}
        exercised.setdefault(link, set()).update(harnesses)
        production = inputs.keys() - harnesses
        require(production and BRIDGES[key].path in harnesses and production <= units.keys(),
                f"{key}: missing implementation contracts")
        checked = {}
        for path in production:
            unit = units[path]
            require(unit["scope"] == "implementation-contract" and unit["executable_contracts"]
                    and unit["direct_callers"] and digest(ROOT / path) == inputs[path],
                    f"{key}: unrelated implementation input {path}")
            checked[path] = {"key": unit["key"], "evidence": unit["evidence"]}
        for domain in (detail["provider"], detail["consumer"]):
            sources = network["domains"][domain]["inputs"]
            require(production.intersection(sources)
                    and all(sources.get(path) == inputs[path] for path in harnesses),
                    f"{key}: input absent from {domain}")
        output[key] = {**bridge, "model": "checked-proof", "handoff": detail["status"],
                       "contract_sha256": detail["contract_sha256"], "production_units": checked}
    require(exercised == {edge: files for edge, files in bound.items() if files},
            "handoff proofs differ from the interface inventory")
    return output


SOURCE_CALLS = {
    (COUNTER, "canonical_fact"): ["crates/norn-kernel/src/commit/mod.rs::CommitModel::canonical"],
    (COUNTER, "check_parent_compatibility"): ["crates/norn-cell/src/migration.rs::check_surviving_lineage"],
    (COUNTER, "rooted_chain"): ["crates/norn-kernel/src/decision_commit.rs::TypeCatalog::storage_chain"],
    (COUNTER, "walk_ancestry"): ["crates/norn-kernel/src/decision_commit.rs::TypeCatalog::project_ancestry"],
    (HISTORY, "storage_root"): ["crates/norn-cell/src/read/objects.rs::HostReader::root_type"],
    (HISTORY, "decode_high_water"): ["crates/norn-cell/src/read/objects.rs::HostReader::high_water"],
    (REPLAY, "reusable_source_version"): ["crates/norn-kernel/src/action_commit/v2_publication.rs::Publication::check"],
    (REPLAY, "check_publication_sources"): ["crates/norn-kernel/src/action_commit/v2_publication.rs::Publication::check"],
    (CAS, "compare_version"): ["crates/norn-kernel/src/commit/mod.rs::check_fact_version",
                              "crates/norn-kernel/src/commit/mod.rs::check_commit"],
}


SOURCE_THEOREMS = {
    COUNTER: (
        "shared_ancestor_has_one_root",
        "complete_catalog_paths_never_repeat",
        "strictly_ordered_implies_unique_definitions",
        "defined_paths_share_definitions",
        "retained_ancestry_stays_in_candidate",
        "retained_type_keeps_root",
        "catalog_path_is_bounded",
        "catalog_path_is_unique",
        "walked_levels_are_complete",
        "same_catalog_paths_share_definitions",
    ),
    REPLAY: ("publication_requires_every_current_source",),
    CAS: ("cas_safe",),
}


def source_version_decision(bridge, units):
    material, _ = bridge_material("versions")
    require(bridge.get("model") == "checked-proof" and bridge.get("handoff") == "unknown"
            and all(bridge.get(key) == value for key, value in material.items())
            and bridge["queries"].get("resolve_version_key", {}).get("mode") == "exec"
            and bridge["queries"].get("counter_alias_exactly_when_paths_meet", {}).get("mode") == "proof"
            and bridge["queries"].get("canonical_lookup_preserves_address", {}).get("mode") == "proof"
            and bridge["queries"].get("compatible_migration_preserves_storage_counter", {}).get("mode") == "proof"
            and bridge["queries"].get("admitted_migration_preserves_resolved_counter", {}).get("mode") == "exec"
            and bridge["queries"].get("read_for_publication", {}).get("mode") == "exec"
            and bridge["queries"].get("staged_version_matches", {}).get("mode") == "exec"
            and bridge["queries"].get("source_versions_permit_commit", {}).get("mode") == "exec"
            and bridge["queries"].get("consistent_aliases_have_one_version", {}).get("mode") == "proof"
            and bridge["queries"].get("source_check_equivalence", {}).get("mode") == "proof"
            and isinstance(bridge.get("production_units"), dict)
            and set(bridge["production_units"]) == {path for path, _ in SOURCE_CALLS},
            "incomplete source version proof or unsupported handoff grade")
    for path, theorems in SOURCE_THEOREMS.items():
        unit = units.get(path, {})
        require(set(theorems) <= set(unit.get("theorem_statements", {})),
                f"missing source version theorem in {path}")
    contracts = {}
    for (path, symbol), callers in SOURCE_CALLS.items():
        unit = units.get(path, {})
        require(unit.get("scope") == "implementation-contract" and unit.get("caller_evidence") == "structural"
                and unit.get("evidence") in {"checked-proof", "cached-verdict"}
                and bridge["production_units"].get(path) == {"key": unit["key"], "evidence": unit["evidence"]}
                and symbol in unit["executable_contracts"]
                and set(callers) <= set(unit["direct_callers"].get(symbol, [])),
                f"unbound version decision {path}#{symbol}")
        contracts[path + "#" + symbol] = {"contract_sha256": unit["executable_contracts"][symbol],
                                         "callers": callers, "unit_key": unit["key"]}
    return {"decision": "checked-proof", "scope": bridge["scope"], "contracts": contracts,
            "queries": bridge["queries"], "assumptions": bridge["assumptions"], "caller_wiring": "structural",
            "catalog_extraction": "structural", "staging_completeness": "unknown",
            "staged_map_correspondence": "unknown", "schema_transitions": "unknown",
            "snapshot_correspondence": "unknown", "whole_commit": "unknown"}


def challenge_source_binding(bridge, units):
    for (path, symbol), callers in SOURCE_CALLS.items():
        unit = units[path]
        trimmed_contracts = {k: v for k, v in unit["executable_contracts"].items() if k != symbol}
        reject(lambda tc=trimmed_contracts, u=unit, p=path: source_version_decision(
            bridge, {**units, p: {**u, "executable_contracts": tc}}),
               f"omitted version contract {path}#{symbol}")
        for site in callers:
            remaining = [other for other in unit["direct_callers"][symbol] if other != site]
            for mutated in (remaining, [*remaining, site + "_other"]):
                bad = {**unit, "direct_callers": {**unit["direct_callers"], symbol: mutated}}
                reject(lambda b=bad, p=path: source_version_decision(bridge, {**units, p: b}),
                       f"omitted or substituted version caller {site}")
    for path, theorems in SOURCE_THEOREMS.items():
        unit = units[path]
        for theorem in theorems:
            trimmed = {k: v for k, v in unit["theorem_statements"].items() if k != theorem}
            bad = {**unit, "theorem_statements": trimmed}
            reject(lambda b=bad, p=path: source_version_decision(bridge, {**units, p: b}),
                   f"omitted version theorem {path}#{theorem}")
    for name, info in bridge["queries"].items():
        omitted = {k: v for k, v in bridge["queries"].items() if k != name}
        flipped = {**bridge["queries"], name: {**info, "mode": "proof" if info["mode"] == "exec" else "exec"}}
        reject(lambda q=omitted: source_version_decision({**bridge, "queries": q}, units),
               f"omitted version query {name}")
        reject(lambda q=flipped: source_version_decision({**bridge, "queries": q}, units),
               f"mismatched version query mode {name}")
    stale_inputs = {**bridge["inputs_sha256"], COUNTER: "0" * 64}
    stale_units = {**bridge["production_units"], COUNTER: {**bridge["production_units"][COUNTER], "key": "0" * 64}}
    for key, value in (("queries", {}), ("assumptions", []), ("handoff", "checked-proof"),
                       ("production_units", {}), ("production_units", stale_units),
                       ("inputs_sha256", stale_inputs), ("rejected_mutants", {})):
        reject(lambda k=key, v=value: source_version_decision({**bridge, k: v}, units), f"substituted version {key}")


def progress(engine, units, controls):
    def coverage(rows):
        return {"checked": sum(row["status"] == "checked-proof" for row in rows), "required": len(rows)}
    network = engine["review"]["network"]
    def local(kind, field=None):
        matching = [unit for unit in units.values() if unit["scope"] == kind]
        fresh = "sampled" if kind == "trace-or-script" else "checked-proof"
        require(matching and all(unit["evidence"] in {fresh, "cached-verdict"} for unit in matching),
                f"{kind}: missing or misclassified evidence")
        def count(unit):
            return len(unit[field]) if field else 1
        return {"sampled" if fresh == "sampled" else "checked":
                    sum(count(unit) for unit in matching if unit["evidence"] == fresh),
                "cached": sum(count(unit) for unit in matching if unit["evidence"] == "cached-verdict"),
                "required": sum(map(count, matching))}
    rust = {path: unit for path, unit in units.items() if unit["scope"] == "implementation-contract"}
    return {
        "journeys": coverage(engine["journeys"]), "handoffs": coverage(network["links"].values()),
        "rust_modules": local("implementation-contract"),
        "production_calls": {
            "evidence": "structural", "runtime_reachability": "unknown",
            "modules_with_direct_caller": sum(bool(unit["direct_callers"]) for unit in rust.values()),
            "modules_without_direct_caller": sorted(path for path, unit in rust.items() if not unit["direct_callers"]),
            "contracts_with_direct_caller": sum(len(unit["direct_callers"]) for unit in rust.values()),
            "contracts_without_direct_caller": sum(len(unit["without_direct_caller"]) for unit in rust.values()),
        },
        "executable_contracts": local("implementation-contract", "executable_contracts"),
        "named_theorems": local("implementation-contract", "theorem_statements"),
        "spock_models": local("protocol-model"),
        "spock_traces_and_scripts": local("trace-or-script"),
        "faults": {
            "rejected": len(controls["controls"]) + sum(len(item["rejected_mutants"])
                       for group in ("handoffs", "local_compositions") for item in controls[group].values()),
            "required": len(CONTROLS) + sum(len(faults) for bridge in COMPOSITIONS.values()
                                           for _, faults in bridge.queries.values()),
            "evidence": "sampled",
        },
    }


def reject(change, reason):
    try:
        change()
    except ValueError:
        return
    raise ValueError("evidence control survived: " + reason)


def rekeyed_admission(replay, scopes, backend, unit_id, admission):
    check = dict(scopes[unit_id]["check"])
    if admission is None:
        check.pop("admission_sha256", None)
    else:
        check["admission_sha256"] = admission
    updated_scopes = {**scopes, unit_id: {**scopes[unit_id], "check": check}}
    input_digests = {path.replace("\\", "/"): digest(ROOT / path) for path in scopes[unit_id]["inputs"]}
    key = replay_keys.key_for(replay["material_schema"], unit_id, check,
                              replay["tool_fingerprints"][backend], input_digests)
    updated_units = [{**item, "key": key} if item["id"] == unit_id else item for item in replay["units"]]
    by_id = {item["id"]: item for item in updated_units}
    aggregate = sha("".join(by_id[name]["key"] for name in replay["unit_order"]).encode("ascii"))
    return {**replay, "units": updated_units, "key": aggregate}, updated_scopes


def combine(folder, revision, base, expected):
    names = ("engine", "lean", "verus", "spock", "controls")
    files = {name: folder / (name + ".json") for name in names}
    digests = {name: digest(file) for name, file in files.items()}
    for name, pinned in expected.items():
        require(digests[name] == pinned, f"wrong job output for {name}")
    engine, lean, verus, spock, controls = [read(files[name]) for name in names]
    check_binding(engine, revision)
    policy = read(POLICY)
    require(policy == engine["review"]["policy"], "policy differs across tools")
    layers, interfaces = check_journeys(engine)
    surfaces = engine["review"]["surfaces"]
    clients = check_clients(surfaces)
    reject(lambda: check_clients({**surfaces, "client": surfaces["legacy_client"]}), "archived client promotion")
    network = check_network(engine["review"], layers, interfaces)
    open_providers = providers.validate(controls, network, layers)
    reject(lambda: providers.validate(controls, network, layers, providers.PROVIDERS[:-1]),
           "provider registry omission")
    promoted = [dict(item, status="checked-proof") for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, promoted),
           "unearned producer closure")
    wrong_symbol = [dict(item, producers=[dict(item["producers"][0], symbol="unrelated")]
                         + item["producers"][1:]) for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, wrong_symbol),
           "invented producer symbol")
    no_producer = [dict(item, producers=[]) for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, no_producer),
           "missing producer")
    missing_endpoint = [dict(item, producers=[producer for producer in item["producers"]
                          if (producer["domain"], producer["path"], producer["symbol"])
                          not in providers.REQUIRED_PRODUCERS[item["id"]]])
                       for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, missing_endpoint),
           "missing required producer endpoint")
    wrong_domain = [dict(item, consumer={**item["consumer"], "domain": "derived"})
                    for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, wrong_domain),
           "misassigned consumer domain")
    wrong_model = [dict(item, model={**item["model"], "symbol": "selected_identities"})
                   if item["bridge"] == "grid" else item for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, wrong_model),
           "unrelated model endpoint")
    wrong_binding = [dict(item, consumer=providers.PROVIDERS[-1]["consumer"])
                     if item["id"] == "SEARCH-CURRENT-DISCLOSURE" else item for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, wrong_binding),
           "unrelated consumer in correct domain")
    wrong_query = [dict(item, model={**item["model"], "symbol": "label_flows"})
                   if item["id"] == "GRID-DISCLOSURE-INPUTS" else item for item in providers.PROVIDERS]
    reject(lambda: providers.validate(controls, network, layers, wrong_query),
           "unrelated proved query in correct bridge")
    index = network["production_functions"]
    path = "crates/norn-api/src/authz.rs"
    host_method = "DevHost::read_unconditional"
    for functions in ([fn for fn in index[path] if fn != host_method], [*index[path], host_method]):
        edited = {**network, "production_functions": {**index, path: functions}}
        reject(lambda: providers.validate(controls, edited, layers),
               "absent or ambiguous production method")
    no_claim = [dict(item) for item in providers.PROVIDERS]
    no_claim[0].pop("claim")
    reject(lambda: providers.validate(controls, network, layers, no_claim),
           "missing provider claim")
    contracts = engine["review"]["contracts"]
    impact.check_impact(network, contracts, interfaces, base)
    check_locality(contracts, interfaces, network["feature_links"])
    reject(lambda: impact.check_impact({**network, "impact": None}, contracts, interfaces, base),
           "omitted impact analysis")
    plan = network["impact"]
    stale = dict(network["feature_evidence_sha256"])
    stale["action"] = stale["health"]
    reject(lambda: check_network({**engine["review"], "network": {**network, "feature_evidence_sha256": stale}},
                                 layers, interfaces), "feature evidence from the wrong implementation")
    changed = list(plan["recheck_links"])
    changed = changed[1:] if changed else [next(iter(network["links"]))]
    bad_plan = {**network, "impact": {**plan, "recheck_links": changed}}
    reject(lambda: impact.check_impact(bad_plan, contracts, interfaces, base), "incorrect handoff impact")
    links = dict(network["links"])
    links.pop("durable->authority")
    missing = {**engine["review"], "network": {**network, "links": links}}
    reject(lambda: check_network(missing, layers, interfaces), "omitted restored-read handoff")
    links["durable->authority"] = {**network["links"]["durable->authority"], "status": "checked-proof"}
    reject(lambda: check_network(missing, layers, interfaces), "unearned handoff proof")
    scopes = engine["review"]["units"]
    replay = {"verus": verus, "spock": spock}
    raw_units = check_units(engine["binding"], scopes, replay)
    units = bind_callers(engine["review"], raw_units)
    check_journeys(engine, units)
    calls = engine["review"]["production_calls"]
    linked = next(path for path, entries in calls.items() if entries)
    decoy = {linked: {"unrelated": [linked + "::unrelated"]}}
    for change in ({linked: {}}, decoy):
        spoof = {**engine["review"], "production_calls": {**calls, **change}}
        reject(lambda review=spoof: bind_callers(review, raw_units), "missing or substituted implementation caller")
    products = product_theorems(units)
    without_proofs = {name: {**unit, "theorem_statements": {}} for name, unit in units.items()}
    reject(lambda: product_theorems(without_proofs), "executable verification standing in for product theorems")
    wrong = {**verus["units"][0], "key": "0" * 64}
    reject(lambda: replay_keys.validate({**verus, "units": [wrong, *verus["units"][1:]]}, scopes, "verus"),
           "forged unit key")
    reject(lambda: replay_keys.validate({**spock, "key": "0" * 64}, scopes, "spock"), "forged aggregate")
    reject(lambda: replay_keys.validate({**verus, "tool_fingerprints": {"verus": "0" * 64}}, scopes, "verus"),
           "replaced proof tool")
    verus_admission = admission_digest("verus")
    spock_admission = admission_digest("spock")
    require(verus_admission != spock_admission, "Verus and Spock admission digests must differ")
    spock_targets = []
    for kind in ("spock-traces", "spock-prove", "spock-script"):
        unit_id = next((name for name, scope in scopes.items() if scope["check"]["kind"] == kind), None)
        require(unit_id is not None, f"missing {kind} proof unit")
        spock_targets.append(("spock", spock, unit_id, verus_admission))
    for backend, backend_replay, unit_id, other_admission in [
        ("verus", verus, verus["units"][0]["id"], spock_admission),
        *spock_targets,
    ]:
        kind = scopes[unit_id]["check"]["kind"]
        unchanged_replay, _ = rekeyed_admission(
            backend_replay, scopes, backend, unit_id, scopes[unit_id]["check"]["admission_sha256"]
        )
        require(unchanged_replay["key"] == backend_replay["key"], f"{kind}: rekey helper drifted from replay key")
        for label, tampered in (("stale", "0" * 64), ("cross-tool", other_admission), ("omitted", None)):
            bad_replay, bad_scopes = rekeyed_admission(backend_replay, scopes, backend, unit_id, tampered)
            require(bad_replay["key"] != backend_replay["key"], f"{kind}: {label} admission left cache key unchanged")
            reject(lambda br=bad_replay, bs=bad_scopes, b=backend: replay_keys.validate(br, bs, b),
                   f"{label} {kind} admission")
            stale_reports = {**replay, backend: bad_replay}
            reject(lambda bs=bad_scopes, sr=stale_reports: check_units(engine["binding"], bs, sr),
                   f"{label} {kind} admission in replay")
    spock_prove_id = spock_targets[1][2]
    bad_spock, bad_spock_scopes = rekeyed_admission(spock, scopes, "spock", spock_prove_id, "0" * 64)
    cached_bad_spock = {
        **bad_spock,
        "units": [{**item, "outcome": "cached"} if item["id"] == spock_prove_id else item
                  for item in bad_spock["units"]],
    }
    reject(lambda: check_units(engine["binding"], bad_spock_scopes, {"verus": verus, "spock": cached_bad_spock}),
           "cached Spock verdict with stale admission")
    check_lean(lean, policy)
    check_controls(controls, units)
    handoffs = partial_handoffs(controls, units, interfaces, network)
    source_versions = source_version_decision(handoffs["versions"], units)
    challenge_source_binding(handoffs["versions"], units)
    local_compositions = domain_compositions(controls, units, interfaces, network)
    reject(lambda: domain_compositions(controls, units, {**interfaces, "proof_inputs": {}}, network),
           "local composition without a domain binding")
    totals = progress(engine, units, controls)
    script = next(name for name, result in units.items() if result["scope"] == "trace-or-script")
    mislabeled = {**units, script: {**units[script], "evidence": "checked-proof"}}
    reject(lambda: progress(engine, mislabeled, controls), "trace counted as a proof")
    require(totals["faults"]["required"] == totals["faults"]["rejected"], "missing rejection result")
    certified_checked = sum(row["status"] == "checked-proof" for row in engine["journeys"])
    require(totals["journeys"]["checked"] == certified_checked
            and certified_checked < totals["journeys"]["required"]
            and not totals["handoffs"]["checked"],
            "local results promoted to complete proof")
    spock_pins = read(ROOT / SPOCK_OBLIGATIONS)
    qty_id = "spock:prove:quantity-ledger"
    qty_check = scopes[qty_id]["check"]
    qty_src = (ROOT / qty_check["dir"] / (qty_check["spec"] + ".spock")).read_text()
    for trivial in (
        "true", "{ true }", "!false", "1 == 1", "{ (1) == { 1 } }",
        "true && true", "true || valid(self.data.gross)", "valid(self.data.gross) || true",
        "valid(self.data.gross) ==> true", "self.data.now <= self.data.now",
        "self.data.now >= self.data.now", "!(self.data.now != self.data.now)",
    ):
        gutted_qty = qty_src.replace(
            "fn partial(self) -> Bool { valid(self.data.gross) && valid(self.data.net) }",
            f"fn partial(self) -> Bool {{ {trivial} }}",
        )
        reject(lambda s=gutted_qty: spock_obligation_contracts(qty_check, qty_id, spock_pins[qty_id], s),
               f"gutted Spock invariant set to {trivial}")
    noop_next_qty = qty_src.replace(
        "action next(self) -> State {",
        "action next(self) -> State { self } action unused_next(self) -> State {",
    )
    reject(lambda: spock_obligation_contracts(qty_check, qty_id, spock_pins[qty_id], noop_next_qty),
           "no-op Spock next transition")
    idle_next_qty = qty_src.replace("next = State::next;", "next = State::idle;")
    reject(lambda: spock_obligation_contracts(qty_check, qty_id, spock_pins[qty_id], idle_next_qty),
           "redirected Spock next binding")
    reject(lambda: spock_obligation_contracts({**qty_check, "specification_sha256": "0" * 64},
                                              qty_id, spock_pins[qty_id], qty_src),
           "tampered Spock specification digest")
    trimmed_stmts = {k: v for k, v in qty_check["obligation_statements"].items() if k != "State::partial"}
    reject(lambda: spock_obligation_contracts({**qty_check, "obligation_statements": trimmed_stmts},
                                              qty_id, spock_pins[qty_id], qty_src),
           "omitted Spock obligation statement")
    uncertified_idx = next(
        i for i, row in enumerate(engine["journeys"])
        if not (row["feature"] == "health" and row["entry"] == "GET /healthz PublicHealth Reads"
                and row["profile"] == "cell")
    )
    promoted_uncertified = [
        {**row, "status": "checked-proof", "open_layers": [], "open_links": []}
        if i == uncertified_idx else row
        for i, row in enumerate(engine["journeys"])
    ]
    reject(lambda: check_journeys({**engine, "journeys": promoted_uncertified}, units),
           "uncertified journey promotion")
    healthz_cert = engine["review"]["contracts"]["journey_certificates"]["healthz_cell"]
    if not healthz_cert.get("proof_units"):
        healthz_idx = next(
            i for i, row in enumerate(engine["journeys"])
            if row["feature"] == "health" and row["entry"] == "GET /healthz PublicHealth Reads"
            and row["profile"] == "cell"
        )
        promoted_empty = [
            {**row, "status": "checked-proof", "open_layers": [], "open_links": []}
            if i == healthz_idx else row
            for i, row in enumerate(engine["journeys"])
        ]
        reject(lambda: check_journeys({**engine, "journeys": promoted_empty}, units),
               "certified journey promoted with empty proof_units")
    impl_unit = next(name for name, item in units.items() if item["scope"] == "implementation-contract")
    model_unit = next(name for name, item in units.items() if item["scope"] == "protocol-model")
    def without_unit(base_layers, target_unit):
        return {
            name: {**spec, "units": [u for u in spec["units"] if u != target_unit]}
            for name, spec in base_layers.items()
        }
    reject(lambda: _expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                           engine, layers, network, units),
           "unrelated layer unit accepted in journey certificate")
    layers_with_dup = {**layers, "delivery": {**layers["delivery"], "units": [impl_unit]}}
    reject(lambda: _expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                           engine, layers_with_dup, network, units),
           "duplicate layer unit accepted in journey certificate")
    layers_with_model = {
        **without_unit(layers, model_unit),
        "delivery": {**layers["delivery"], "units": [model_unit]},
    }
    reject(lambda: _expected_certified_row({**healthz_cert, "proof_units": [model_unit]},
                                           engine, layers_with_model, network, units),
           "bare protocol model unit accepted in journey certificate")
    layers_with_script = {
        **without_unit(layers, script),
        "delivery": {**layers["delivery"], "units": [script]},
    }
    reject(lambda: _expected_certified_row({**healthz_cert, "proof_units": [script]},
                                           engine, layers_with_script, network, units),
           "sampled trace unit accepted in journey certificate")
    reject(lambda: _expected_certified_row(
        {**healthz_cert, "active_layers": ["authority", "delivery"], "active_links": []},
        engine, layers, network, units),
        "omitted handoff between active layers accepted in journey certificate")
    moved_impl = without_unit(layers, impl_unit)
    delivery_layers_unbound = {
        **moved_impl,
        "delivery": {**moved_impl["delivery"], "units": [impl_unit], "callers": {}, "gap": ""},
    }
    fresh_units = {**units, impl_unit: {**units[impl_unit], "evidence": "checked-proof"}}
    reject(lambda: _expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                           engine, delivery_layers_unbound, network, fresh_units),
           "delivery unit without dispatch_chain caller accepted in journey certificate")
    delivery_callers = {
        f"{impl_unit}#bound": ["crates/norn-api/src/http_server.rs::ServerState::handle"],
    }
    delivery_layers_open = {
        **moved_impl,
        "delivery": {
            **moved_impl["delivery"],
            "units": [impl_unit],
            "callers": delivery_callers,
            "gap": "open delivery gap",
        },
    }
    delivery_layers_closed = {
        **moved_impl,
        "delivery": {
            **moved_impl["delivery"],
            "units": [impl_unit],
            "callers": delivery_callers,
            "gap": "",
        },
    }
    cached_units = {**units, impl_unit: {**units[impl_unit], "evidence": "cached-verdict"}}
    require(_expected_certified_row({**healthz_cert, "proof_units": []},
                                    engine, delivery_layers_closed, network, fresh_units)
            == (["delivery"], [], "awaiting-composition"),
            "empty proof_units promoted certified journey")
    require(_expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                    engine, delivery_layers_open, network, fresh_units)
            == (["delivery"], [], "awaiting-composition"),
            "non-empty delivery gap promoted certified journey")
    require(_expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                    engine, delivery_layers_closed, network, cached_units)[2] == "unknown",
            "cached unit promoted certified journey")
    require(_expected_certified_row(
        {**healthz_cert, "active_layers": ["authority", "delivery"],
         "active_links": ["authority->delivery"], "proof_units": [impl_unit]},
        engine, delivery_layers_closed, network, fresh_units)[2] == "unknown",
        "unproved active link promoted certified journey")
    require(_expected_certified_row({**healthz_cert, "proof_units": [impl_unit]},
                                    engine, delivery_layers_closed, network, fresh_units)
            == ([], [], "checked-proof"),
            "valid certified journey with closed delivery gap and fresh unit failed to promote")
    reject(lambda: partial_handoffs(controls, units, {**interfaces, "proof_inputs": {}}, network),
           "handoff proof without an interface binding")
    first_unit = CONTROLS[0][2]
    first_check = scopes[first_unit]["check"]
    first_pins = read(ROOT / impact.OBLIGATIONS)[first_unit]
    reject(lambda: named_contracts({**first_check, "admission_sha256": "0" * 64}, first_unit, first_pins),
           "outdated proof admission")
    reject(lambda: named_contracts({**first_check, "admission_sha256": spock_admission}, first_unit, first_pins),
           "Spock admission accepted for Verus contract")
    reject(lambda: named_contracts({**first_check, "specification_sha256": "0" * 64}, first_unit, first_pins),
           "unapproved specification accepted")
    unpinned = {key: pin for key, pin in first_pins.items() if key != "@specification"}
    reject(lambda: named_contracts(first_check, first_unit, unpinned), "omitted specification digest")
    truncated = {**first_check, "obligations": first_check["obligations"][:-1]}
    reject(lambda: named_contracts(truncated, first_unit, first_pins), "omitted named contract")
    unbound = {**units, first_unit: {**units[first_unit], "executable_contracts": {"unrelated": "0" * 64}}}
    reject(lambda: check_controls(controls, unbound), "unrelated executable proof")
    for key, composition in COMPOSITIONS.items():
        group = "handoffs" if key in BRIDGES else "local_compositions"
        bridge = controls[group][key]
        staged = {**controls[group], key: {**bridge, "queries": {}}}
        reject(lambda: check_controls({**controls, group: staged}, units), "missing composition query")
        unrelated = {"verification-results": {"success": True, "is-verifying-entire-crate": True,
                     "encountered-error": False, "encountered-vir-error": False, "verified": 1, "errors": 0},
                     "times-ms": {"smt": {"smt-run-module-times": [{"function-breakdown": [
                         {"function": "unrelated", "mode:": "exec", "success": True}]}]}}}
        reject(lambda: check_bridge_queries(Path(composition.path), unrelated, bridge["queries"]),
               "unrelated composition theorem")
        stem = Path(composition.path).stem
        valid_queries = [{"function": f"{stem}::{name}", "mode:": item["mode"], "success": True}
                         for name, item in bridge["queries"].items()]
        first_name, first_item = next(iter(bridge["queries"].items()))
        if len(valid_queries) > 1:
            short_count = {"verification-results": {"success": True, "is-verifying-entire-crate": True,
                           "encountered-error": False, "encountered-vir-error": False,
                           "verified": len(valid_queries) - 1, "errors": 0},
                           "times-ms": {"smt": {"smt-run-module-times": [{"function-breakdown": valid_queries}]}}}
            reject(lambda r=short_count: check_bridge_queries(Path(composition.path), r, bridge["queries"]),
                   "understated composition verified count")
        submodule_spoof = [{"function": f"other::{first_name}", "mode:": first_item["mode"], "success": True},
                           *valid_queries[1:]]
        wrong_mode = [{"function": f"{stem}::{first_name}",
                       "mode:": "proof" if first_item["mode"] == "exec" else "exec", "success": True},
                      *valid_queries[1:]]
        for label, entries in (("submodule query spoof", submodule_spoof), ("wrong query mode", wrong_mode)):
            spoofed = {"verification-results": {"success": True, "is-verifying-entire-crate": True,
                       "encountered-error": False, "encountered-vir-error": False,
                       "verified": len(valid_queries), "errors": 0},
                       "times-ms": {"smt": {"smt-run-module-times": [{"function-breakdown": entries}]}}}
            reject(lambda r=spoofed: check_bridge_queries(Path(composition.path), r, bridge["queries"]), label)
        omitted = {k: v for k, v in controls[group].items() if k != key}
        reject(lambda: check_controls({**controls, group: omitted}, units), "omitted composition proof")
    reject(lambda: check_units({**engine["binding"], "tree": "stale"}, scopes, replay), "stale source")
    reject(lambda: check_units(engine["binding"], scopes, {"verus": verus}), "missing backend")
    reject(lambda: check_journeys({**engine, "journeys": engine["journeys"][1:]}), "missing observer")
    reject(lambda: check_lean({**lean, "checked_declarations": ["unrelated"]}, policy), "irrelevant theorem")
    reject(lambda: check_lean({**lean, "version_scan": {**lean["version_scan"], "rejected_sources": {}}}, policy),
           "omitted cost control")
    for name in policy["laws"]:
        tampered = {**lean["required_laws"], name: {**lean["required_laws"][name], "counterexample": "unrelated"}}
        reject(lambda: check_lean({**lean, "required_laws": tampered}, policy), f"substituted fault for {name}")
    reject(lambda: check_lean({**lean, "modules": {}}, policy), "missing proof dependencies")
    uses = lean["upstream"]
    first, *rest = uses["direct_uses"]
    for field, altered in (
        ("libraries", {**uses["libraries"], "mathlib": "0" * 40}),
        ("kernel_replay", "unavailable"),
        ("direct_uses", rest),
        ("direct_uses", [{**first, "origin": "Other"}, *rest]),
        ("direct_uses", [uses["rejected_unused_imports"][0], *rest]),
        ("local_uses", []),
        ("rejected_unused_imports", []),
    ):
        reject(lambda: check_lean({**lean, "upstream": {**uses, field: altered}}, policy),
               f"unbound upstream evidence for {field}")
    reject(lambda: check_lean({**lean, "cash_model_controls": {}}, policy), "omitted model fault")
    reject(lambda: check_lean({**lean, "treasury_ir_controls": {}}, policy), "omitted fixture fault")
    reject(lambda: check_binding({**engine, "release_ready": True}, revision), "unearned release claim")
    reject(lambda: check_binding({**engine, "release_composition": "checked-proof"}, revision),
           "invented journey proof composition")
    reject(lambda: check_binding({**engine, "release_composition": "not-implemented"}, revision),
           "stale release composition mode")
    claims = {law: {
        "domain": definition["domain"],
        "conditional_model": "checked-proof",
        "theorem": definition["theorem"],
        "implementation": "unknown",
        "rejected_mutations": [k for k, v in controls["controls"].items() if v["law"] == law],
        "requires": definition["requires"],
    } for law, definition in policy["laws"].items()}
    return {
        "format": "norn/assurance-replay@1", "binding": engine["binding"], "inputs_sha256": digests,
        "proof_minimum": policy["minimum"], "claims": claims, "units": units,
        "domain_impact": network["impact"], "product_theorems": products,
        "feature_evidence_sha256": network["feature_evidence_sha256"],
        "model_modules": lean["modules"], "generated_clients": clients,
        "upstream": lean["upstream"],
        "negative_model_theorems": {name: row["counterexample"] for name, row in lean["required_laws"].items()},
        "partial_handoff_checks": handoffs, "local_compositions": local_compositions, "progress": totals,
        "open_providers": open_providers,
        "source_versions": source_versions,
        "marking_storage": {
            "unit": units["crates/norn-cell/src/marking_evidence.rs"],
            "scope": "one versioned insertion, replacement or removal at any position in a complete sparse snapshot",
            "theorem": "slot_edit_preserves_complete_read",
            "assumptions": ["one slot per property", "exact initial revision and cardinality",
                            "slot and count belong to the same object", "atomic isolated write"],
            "open": ["SQL selection and encoding", "lineage", "recovery", "migration and physical durability"],
            "whole_handoff": "unknown",
        },
        "row_disclosure": {
            "decision_contract": units["crates/norn-api/src/privacy/row_visibility.rs"],
            "history_theorem": "public_rows_are_exactly_the_permitted_history",
            "scope": "ordered sequences of authority, quarantine, identity, value and optional classification inputs",
            "withheld": ["object type", "object ID", "scope"],
            "open": ["mapping from SQL rows", "input alignment and order", "field masking", "wire encoding", "timing"],
            "whole_journey": "unknown",
        },
        "declared_lifecycle": {
            "certificate_soundness": "checked-proof", "fewest_declared_transitions": "checked-proof",
            "rank_decision": units["crates/norn-checker/src/feature_reachability/rank_core.rs"],
            "incoming_rank_model": "checked-proof",
            "executable_decision_scope": "numeric graph, predecessor IDs, initial bits, exact shortest positive distance or no nonempty path",
            "graph_construction": "structural from artifact to numeric state IDs",
            "incoming_index": "exact numeric edge multiplicities, in-range sources, initial bits and ranks",
            "assumption": "the numeric state IDs and edge list encode exactly the declared lifecycle",
            "extraction_and_checker": "unknown",
            "semantic_reachability": "unknown",
        },
        "declared_capacity_frontier": {
            "membership": units["crates/norn-checker/src/decision/frontier_core.rs"],
            "scope": "scored feasible entries only, at most 256 alternatives in a submitted goal",
            "lower_is_better": ["cost", "changes", "uncovered", "worst_shortfall"],
            "higher_is_better": ["covered_paths"],
            "tie_policy": "keep every nondominated index",
            "model_ties_and_returned_dominator_for_each_excluded_entry": "checked-proof",
            "model_scope": "arbitrary lists of scored alternatives, natural-number coordinates",
            "binding": "structural",
            "score_correspondence": "unknown", "global_optimum": "unknown", "application": "unknown",
        },
        "accepted_reservation": {
            "conservation_and_fair_expiry_in_model": "checked-proof",
            "scope": "one accepted scalar hold, nondecreasing clock reaching deadline, weakly fair expiry",
            "decision_contract": units["crates/norn-kernel/src/quantity/resolution_core.rs"],
            "open": ["admission", "multi-leg arithmetic", "scheduler", "transaction and replay", "model correspondence"],
            "implementation": "unknown",
        },
        "treasury_instance": {
            "five_promises_in_model": "checked-proof", "implementation": "unknown",
            "scope": "one shift, fixed cashier, explicit test policy and actor grant, atomic journal, fair receipt delivery",
            "fixture": "base policy lacks a release grant",
            "leakage": "an exact band tells the cashier that the submitted amount equals the balance",
            "policy_sha256": digest(treasury.OVERLAY),
            "structural_controls": lean["treasury_ir_controls"],
            "model_controls": lean["cash_model_controls"],
        },
        "journal_to_policy": {
            "model": "checked-proof", "implementation": "unknown",
            "scope": "single cell, lossless snapshots, hidden lookups and authorized response histories",
        },
        "adaptive_checkpoint": {
            "model": "checked-proof", "implementation": "unknown",
            "scope": "every finite prefix of a response-driven client on the single-cell storage and policy model",
            "preserves": ["responses", "client termination within fuel", "replayed cell", "policy index"],
            "bound": "arbitrary pending snapshot limit, including zero",
            "open": ["production journal", "crash and recovery", "history export", "timing and concurrency"],
        },
        "journal_to_subscription": {
            "model": "checked-proof", "implementation": "unknown",
            "handoffs": ["durable->authority", "authority->delivery"],
            "scope": "one row and live path, successful revocation observed by the SDK, cache and queue values",
            "open": ["implementation correspondence", "notification delay", "socket and ID binding",
                     "timing and error channels", "recipient retention"],
        },
        "probe_cost": {
            **lean["version_scan"], "optimality_in_model": "checked-proof", "implementation": "unknown",
            "limitation": "a repeated key with the same stable response may save a probe",
        },
        "open_handoffs": {edge: link["terms"]["handoff"] for edge, link in network["links"].items()},
        "journeys": len(engine["journeys"]), "open_boundaries": {k: v["gap"] for k, v in layers.items()},
        "release_composition": engine["release_composition"],
        "release_ready": engine["release_ready"], "outstanding": engine["unresolved"],
    }


class TestAntiInflationAndSpockPins(unittest.TestCase):
    def _fixture(self):
        contracts = impact.normalized(tomllib.loads((ROOT / impact.SPEC).read_text()))
        interfaces = impact.normalized(tomllib.loads((ROOT / impact.LINKS).read_text()))
        layers = contracts["layers"]
        feature_links = {
            feature: sorted(
                edge for edge in interfaces["links"]
                if set(edge.split("->")) <= impact.feature_domains(spec, layers)
            )
            for feature, spec in contracts["features"].items()
        }
        network = {
            "links": {edge: {"status": "unknown"} for edge in interfaces["links"]},
            "domains": {
                name: {"inputs": {path: "0" * 64 for path in layer["sources"]}
                       | ({"crates/norn-api/src/runtime.rs": "0" * 64} if name == "delivery" else {})}
                for name, layer in layers.items()
            },
            "production_functions": {
                "crates/norn-api/src/http_server.rs": ["ServerState::handle"],
                "crates/norn-api/src/runtime.rs": ["CellRuntime::dispatch"],
            },
        }
        engine = {"structural_ok": True, "binding": {"dirty_paths": 0}}
        units = {
            "crates/norn-kernel/src/action_commit/v2_claims_core.rs": {
                "scope": "implementation-contract", "evidence": "checked-proof",
            },
            "crates/norn-api/src/http_server_core.rs": {
                "scope": "implementation-contract", "evidence": "checked-proof",
            },
            "spock:prove:visibility": {
                "scope": "protocol-model", "evidence": "checked-proof",
            },
            "spock:traces": {
                "scope": "trace-or-script", "evidence": "sampled",
            },
        }
        scopes = {name: {"kind": item["scope"]} for name, item in units.items()}
        required_laws = contracts["journey_certificates"]["healthz_cell"]["required_laws"]
        return contracts, layers, feature_links, network, engine, units, scopes, required_laws

    def test_shipped_healthz_certificate_awaits_composition(self):
        contracts, layers, feature_links, network, engine, units, scopes, required_laws = self._fixture()
        cert = contracts["journey_certificates"]["healthz_cell"]
        self.assertEqual(cert["proof_units"], [])
        certs = _certificate_index(contracts, layers, feature_links, network, required_laws, scopes)
        self.assertEqual(len(certs), len(contracts["observers"]))
        self.assertEqual(
            _expected_certified_row(cert, engine, layers, network, units),
            (["delivery"], [], "awaiting-composition"),
        )

    def test_rejects_unrelated_unit_bare_model_and_omitted_link(self):
        contracts, layers, feature_links, network, engine, units, scopes, required_laws = self._fixture()
        cert = contracts["journey_certificates"]["healthz_cell"]
        commit_unit = "crates/norn-kernel/src/action_commit/v2_claims_core.rs"
        with self.assertRaises(ValueError):
            _expected_certified_row({**cert, "proof_units": [commit_unit]}, engine, layers, network, units)
        bad_contracts = {
            **contracts,
            "journey_certificates": {"healthz_cell": {**cert, "proof_units": [commit_unit]}},
        }
        with self.assertRaises(ValueError):
            _certificate_index(bad_contracts, layers, feature_links, network, required_laws, scopes)
        dup_layers = {
            **layers,
            "delivery": {
                **layers["delivery"],
                "units": [commit_unit],
                "callers": {f"{commit_unit}#decide": ["crates/norn-api/src/http_server.rs::ServerState::handle"]},
            },
        }
        with self.assertRaises(ValueError):
            _certificate_index(bad_contracts, dup_layers, feature_links, network, required_laws, scopes)
        unbound_delivery = {
            **layers,
            "delivery": {**layers["delivery"], "units": ["crates/norn-api/src/http_server_core.rs"], "callers": {}},
        }
        unbound_contracts = {
            **contracts,
            "journey_certificates": {
                "healthz_cell": {**cert, "proof_units": ["crates/norn-api/src/http_server_core.rs"]},
            },
        }
        with self.assertRaises(ValueError):
            _certificate_index(unbound_contracts, unbound_delivery, feature_links, network, required_laws, scopes)
        with self.assertRaises(ValueError):
            _expected_certified_row(
                {**cert, "proof_units": ["crates/norn-api/src/http_server_core.rs"]},
                engine, unbound_delivery, network, units,
            )
        wrong_caller_delivery = {
            **layers,
            "delivery": {
                **layers["delivery"],
                "units": ["crates/norn-api/src/http_server_core.rs"],
                "callers": {
                    "crates/norn-api/src/http_server_core.rs#ok": [
                        "crates/norn-api/src/route_table.rs::routes",
                    ],
                },
            },
        }
        with self.assertRaises(ValueError):
            _certificate_index(unbound_contracts, wrong_caller_delivery, feature_links, network, required_laws, scopes)
        layers_without_vis = {
            name: {**spec, "units": [u for u in spec["units"] if u != "spock:prove:visibility"]}
            for name, spec in layers.items()
        }
        layers_with_model = {
            **layers_without_vis,
            "delivery": {**layers_without_vis["delivery"], "units": ["spock:prove:visibility"]},
        }
        with self.assertRaises(ValueError):
            _expected_certified_row({**cert, "proof_units": ["spock:prove:visibility"]},
                                    engine, layers_with_model, network, units)
        bad_model_contracts = {
            **contracts,
            "journey_certificates": {"healthz_cell": {**cert, "proof_units": ["spock:prove:visibility"]}},
        }
        with self.assertRaises(ValueError):
            _certificate_index(bad_model_contracts, layers_with_model, feature_links, network, required_laws, scopes)
        with self.assertRaises(ValueError):
            _expected_certified_row(
                {**cert, "active_layers": ["authority", "delivery"], "active_links": []},
                engine, layers, network, units,
            )
        full_closure = sorted(impact.feature_domains(contracts["features"]["health"], layers))
        omitted_link_contracts = {
            **contracts,
            "journey_certificates": {
                "healthz_cell": {**cert, "active_layers": full_closure, "active_links": []},
            },
        }
        with self.assertRaises(ValueError):
            _certificate_index(omitted_link_contracts, layers, feature_links, network, required_laws, scopes)

    def test_requires_closed_gap_and_promotes_valid_delivery_unit(self):
        contracts, layers, feature_links, network, engine, units, scopes, required_laws = self._fixture()
        cert = contracts["journey_certificates"]["healthz_cell"]
        delivery_unit = "crates/norn-api/src/http_server_core.rs"
        delivery_callers = {
            f"{delivery_unit}#healthz_ok": ["crates/norn-api/src/http_server.rs::ServerState::handle"],
        }
        open_layers = {
            **layers,
            "delivery": {
                **layers["delivery"],
                "units": [delivery_unit],
                "callers": delivery_callers,
                "gap": "open delivery gap",
            },
        }
        bound_contracts = {
            **contracts,
            "journey_certificates": {"healthz_cell": {**cert, "proof_units": [delivery_unit]}},
        }
        self.assertEqual(
            len(_certificate_index(bound_contracts, open_layers, feature_links, network, required_laws, scopes)),
            len(contracts["observers"]),
        )
        self.assertEqual(
            _expected_certified_row({**cert, "proof_units": [delivery_unit]},
                                    engine, open_layers, network, units),
            (["delivery"], [], "awaiting-composition"),
        )
        closed_layers = {
            **layers,
            "delivery": {
                **layers["delivery"],
                "units": [delivery_unit],
                "callers": delivery_callers,
                "gap": "",
            },
        }
        self.assertEqual(
            _expected_certified_row({**cert, "proof_units": []},
                                    engine, closed_layers, network, units),
            (["delivery"], [], "awaiting-composition"),
        )
        cached_units = {**units, delivery_unit: {**units[delivery_unit], "evidence": "cached-verdict"}}
        self.assertEqual(
            _expected_certified_row({**cert, "proof_units": [delivery_unit]},
                                    engine, closed_layers, network, cached_units)[2],
            "unknown",
        )
        self.assertEqual(
            _expected_certified_row({**cert, "proof_units": [delivery_unit]},
                                    engine, closed_layers, network, units),
            ([], [], "checked-proof"),
        )

    def test_spock_pins_trivial_rejection_and_noop_next_drift(self):
        pins = impact.parse_spock_obligations((ROOT / SPOCK_OBLIGATIONS).read_text())
        specs = {
            "spock:prove:commitment": ("formal/spock/commitment.spock", "transfer"),
            "spock:prove:reconciliation": ("formal/spock/reconciliation.spock", "reconcile"),
            "spock:prove:handoff": ("formal/spock/handoff.spock", "handoff"),
            "spock:prove:quantity-ledger": ("verification/kernel-v2/models/quantity-ledger.spock", "quantity"),
            "spock:prove:approval": ("verification/kernel-v2/models/approval.spock", "approval"),
            "spock:prove:visibility": ("verification/kernel-v2/models/visibility.spock", "visibility"),
            "spock:prove:timers": ("verification/kernel-v2/models/timers.spock", "timers"),
            "spock:prove:overlay": ("verification/kernel-v2/models/overlay.spock", "overlay"),
            "spock:prove:outbox": ("verification/kernel-v2/models/outbox.spock", "outbox"),
        }
        self.assertEqual(set(pins), set(specs))
        for unit_id, (rel, model) in specs.items():
            extracted = extract_spock_obligations((ROOT / rel).read_text(), model)
            self.assertEqual(extracted, pins[unit_id], unit_id)
        qty_src = (ROOT / "verification/kernel-v2/models/quantity-ledger.spock").read_text()
        for trivial in (
            "true", "(true)", "{ true }", "{ ( { true } ) }", "!false", "!{ (false) }",
            "1 == 1", "{ (1) == { 1 } }", "true && true", "true || valid(self.data.gross)",
            "valid(self.data.gross) || true", "valid(self.data.gross) ==> true",
            "self.data.now <= self.data.now", "self.data.now >= self.data.now",
            "!(self.data.now != self.data.now)",
        ):
            gutted = qty_src.replace(
                "fn partial(self) -> Bool { valid(self.data.gross) && valid(self.data.net) }",
                f"fn partial(self) -> Bool {{ {trivial} }}",
            )
            with self.assertRaises(ValueError, msg=trivial):
                extract_spock_obligations(gutted, "quantity")
        for mutated in (
            qty_src.replace(
                "action next(self) -> State {",
                "action next(self) -> State { self } action unused_next(self) -> State {",
            ),
            qty_src.replace(
                "action next(self) -> State {",
                "action next(self) -> State { any { self } } action unused_next(self) -> State {",
            ),
            qty_src.replace("next = State::next;", "next = State::idle;"),
            qty_src.replace("init = State::init;", "init = State::idle;"),
        ):
            with self.assertRaises(ValueError):
                extract_spock_obligations(mutated, "quantity")
        contracts, layers, *_ = self._fixture()
        self.assertEqual(impact.changed_spock_obligation_domains(pins, pins, layers), set())
        modified = {
            **pins,
            "spock:prove:visibility": {**pins["spock:prove:visibility"], "specification_sha256": "0" * 64},
        }
        self.assertEqual(impact.changed_spock_obligation_domains(pins, modified, layers), {"authority"})
        removed_obl = {
            **pins,
            "spock:prove:visibility": {
                **pins["spock:prove:visibility"],
                "obligation_statements": {
                    k: v for k, v in pins["spock:prove:visibility"]["obligation_statements"].items()
                    if k != "State::preserved"
                },
            },
        }
        with self.assertRaises(ValueError):
            impact.changed_spock_obligation_domains(pins, removed_obl, layers)
        removed_model = {k: v for k, v in pins.items() if k != "spock:prove:visibility"}
        with self.assertRaises(ValueError):
            impact.changed_spock_obligation_domains(pins, removed_model, layers)


if __name__ == "__main__":
    folder, revision, base, verus, spock, controls = sys.argv[1:]
    report = combine(Path(folder), revision, base, {"verus": verus, "spock": spock, "controls": controls})
    print(json.dumps(report, indent=2, sort_keys=True))
