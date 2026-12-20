import hashlib
import json
from pathlib import Path


ACCESS = "treasury.cash_office"
SCOPE = ["org", "environment"]
MARK = "treasury.blind_count"
RELEASE = MARK + "/variance_review"
OVERLAY = Path(__file__).with_name("treasury-release.json")
SHIFT, DRAWER, COUNT = ("treasury.Cash" + obj for obj in ("Shift", "Drawer", "Count"))


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def unique(pairs):
    values = dict(pairs)
    require(len(values) == len(pairs), "duplicate key")
    return values


def index(source):
    parsed = json.loads(source, object_pairs_hook=unique)
    return unique([(item["artifactId"], item) for item in parsed])


def payload(items, name, kind):
    item = items[name + "." + kind]
    require(item["kind"] == kind, name + " kind")
    return item["payload"]


def extension(item, key):
    return item["extensions"]["norn.v2/1.0.0"][key]


def action(items, name, bindings):
    prefix = "treasury." + name
    raw = payload(items, prefix, "action")
    value = extension(raw, "action")
    require(raw["access"] == {"artifactId": ACCESS + ".policy", "version": "2.0.0"} and raw["ledgered"] is True
            and raw["scopeRequired"] == ["orgId", "environmentId"]
            and value["access"] == ACCESS and value["scope"] == SCOPE, name + " policy")
    expected = [{"name": alias, "mode": mode, "objectType": obj} for alias, mode, obj in bindings]
    require(value["contract"] == {"actionId": prefix, "actionVersion": "2", "bindings": expected},
            name + " contract")
    reads = [{"key": "triggerObject", "name": "shift", "objectType": SHIFT}]
    if name == "reconcile_count":
        reads.append({"key": {"link": {"from": "shift", "link": "drawer"}},
                      "name": "drawer", "objectType": DRAWER})
    require(value["slice"] == reads, name + " read bindings")
    require(value["refusals"] == [x["refusal"] for x in value["preconditions"]], name + " refusals")
    return value


def policy(items, counted):
    policy = payload(items, ACCESS, "policy")
    access = extension(policy, "access")
    require(access["policyId"] == ACCESS and access["roles"] == ["cashier"]
            and access["reveal"] == {"supervisor": [MARK]}, "cashier or reveal")
    base = any("norn.declassify" in rule["actions"] for rule in policy["rules"])
    require(not base, "baseline release")
    overlay = json.loads(OVERLAY.read_bytes(), object_pairs_hook=unique)
    granted = overlay == {"ruleId": "test_release_band", "actions": ["norn.declassify"],
                          "resourceType": "norn.Marking", "scope": {"dimensions": SCOPE},
                          "allOf": [{"role": {"anyOf": ["cashier"]}}, {"marking": {"anyOf": [MARK]}}]}
    require(granted, "test grant")
    for name in (DRAWER, COUNT, SHIFT):
        raw = payload(items, name, "entity")
        obj, decl = raw["objectType"], extension(raw, "object")
        require(decl["name"] == obj["name"] == name and decl["scope"] == SCOPE, name + " scope")
        if name == SHIFT:
            require(obj["consumption"] == decl["consumption"] == "affine", "shift consumption")
            link = {"target": DRAWER, "cardinality": {"from": "many", "required": True, "to": "one"}}
            require(decl["links"] == {"drawer": link} and obj["links"] == [{"id": "drawer", **link}],
                    "drawer relation")
            life, = obj["lifecycles"]
            require(life == {"initial": ["open"], "terminal": ["closed"], "property": "status",
                "transitions": [{"from": ["open"], "id": "begin_count", "to": "counting"},
                                {"from": ["counting"], "id": "reconcile_count", "to": "closed"}]},
                "shift lifecycle")
            continue
        fields = unique([(p["id"], p) for p in obj["properties"]])
        for field in (["expected_balance"] if name == DRAWER else ["counted", "variance"]):
            props, wire = decl["properties"][field], fields[field]
            labels = [] if field == "counted" else [MARK]
            require(props.get("markings", []) == wire.get("markings", []) == labels, field + " marking")
            ty = counted if field != "variance" else {**counted, "lo": "-" + counted["hi"]}
            require(props["type"] == ty and wire["type"]["scale"] == ty["scale"]
                    and wire["constraints"] == {"min": ty["lo"], "max": ty["hi"]}, field + " bounds")
    return base, granted


def const(name):
    return {"kind": "const", "value": {"kind": "enum", "value": name}}


def check_body(body, terms, label):
    require([(entry["id"], entry["op"]) for entry in body["lets"]] == terms
            and body["result"] == terms[-1][0], label)


def check_rule(action, rule, terms, label, tables=None):
    parameters = action.get("inputSchema", {})
    program = rule["program"]
    require(rule["params"] == parameters and rule["slice"] == action["slice"]
            and program["params"] == [{"name": k, "ty": v} for k, v in parameters.items()]
            and program.get("tables") == tables, label + " inputs")
    check_body(program["body"], terms, label)


def phases(action, guard, target, phase, next_phase):
    check_rule(action, guard["rule"], [
        (0, {"kind": "read", "path": {"alias": "shift", "property": "status"}}),
        (1, const(phase)), (2, {"kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1}),
    ], "phase refusal")
    check_rule(action, target["rule"], [(0, const(next_phase))], "phase write")
    return (guard["rule"]["program"]["body"]["lets"][1]["op"]["value"]["value"],
            target["rule"]["program"]["body"]["lets"][0]["op"]["value"]["value"])


def bands(rule):
    table, = rule["program"]["tables"]
    require(table["hitPolicy"] == "first", "band priority")
    exact, minor, major = table["arms"]
    interval = lambda lo, hi: {"kind": "dec-interval", "lo": lo, "hi": hi, "scale": 2}
    for arm, pattern, result in [(exact, interval("0.00", "0.00"), "exact"),
                                 (minor, interval("0.01", "50.00"), "minor"), (major, {"kind": "wild"}, "major")]:
        require(set(arm) == {"pats", "body"} and arm["pats"] == [pattern], "band bounds")
        check_body(arm["body"], [(arm["body"]["result"], const(result))], "band outcome")
    return int(minor["pats"][0]["hi"].replace(".", "")), [table]


def extract(source):
    items = index(source)
    begin = action(items, "begin_count", [("shift", "pin", SHIFT)])
    count = action(items, "reconcile_count", [("shift", "consume", SHIFT), ("drawer", "pin", DRAWER),
                                               ("count", "produce", COUNT)])
    amount = count["inputSchema"]["counted"]
    require(amount == {"kind": "decimal", "lo": "0", "hi": "1000000.00", "scale": 2}, "count limits")
    base, granted = policy(items, amount)
    require(not begin.get("inputSchema") and set(count["inputSchema"]) == {"counted"}, "unexpected input")
    start, = begin["preconditions"]
    check, refuse = count["preconditions"]
    require([entry["refusal"] for entry in (start, check, refuse)] ==
            ["treasury.shift_not_open", "treasury.shift_not_counting", "treasury.variance_out_of_band"],
            "refusal order")
    writes = begin["writes"] + count["writes"]
    shift = ("shift", SHIFT, "status")
    require([(w["binding"], w["objectType"], w["property"]) for w in writes] ==
            [shift, ("count", COUNT, "counted"), ("count", COUNT, "variance"), ("count", COUNT, "band"), shift],
            "write targets")
    started, copied, difference, result, closed = writes
    begin_guard, begin_target = phases(begin, start, started, "open", "counting")
    count_guard, count_target = phases(count, check, closed, "counting", "closed")
    delta = [(0, {"kind": "param", "param": 0}),
             (1, {"kind": "read", "path": {"alias": "drawer", "property": "expected_balance"}}),
             (2, {"kind": "bin", "fun": "sub", "lhs": 0, "rhs": 1})]
    check_rule(count, copied["rule"], delta[:1], "count input")
    check_rule(count, difference["rule"], delta, "private variance")
    minor, tables = bands(result["rule"])
    released = delta + [(3, {"kind": "un", "fun": "abs", "arg": 2}),
                        (7, {"kind": "match", "scrutinees": [3], "table": 0}),
                        (8, {"kind": "declassify", "rule": RELEASE, "value": 7})]
    check_rule(count, result["rule"], released, "band release", tables)
    require(set(refuse["payload"]) == {"band"}, "refusal payload")
    check_rule(count, refuse["payload"]["band"], released, "refusal release", tables)
    check_rule(count, refuse["rule"], released + [
        (9, const("major")), (10, {"kind": "bin", "fun": "eq", "lhs": 8, "rhs": 9}),
    ], "major refusal", tables)
    label = result["rule"]["program"]["body"]["lets"][-1]["op"]["rule"]
    values = {"beginGuard": begin_guard, "beginTarget": begin_target, "countGuard": count_guard,
              "countTarget": count_target, "releaseRule": label}
    return "\n".join(["namespace Treasury",
        f'def minorMaximum : Nat := {minor}',
        f'def maximumCount : Nat := {int(amount["hi"].replace(".", ""))}',
        f'def baseRelease : Bool := {json.dumps(base)}',
        f'def testRelease : Bool := {json.dumps(granted)}',
        *(f'def {key} : String := {json.dumps(value)}' for key, value in values.items()),
        "end Treasury", ""])


def controls(source):
    digests = {}
    for name, reason in [("inverted_begin_refusal", "phase refusal"), ("removed_declassification", "band release"),
                         ("changed_minor_boundary", "band bounds"), ("wrong_variance_property", "write targets"),
                         ("lost_marking", "expected_balance marking"), ("reusable_shift", "shift consumption"),
                         ("unapproved_release", "baseline release"), ("optional_drawer", "drawer relation"),
                         ("substituted_drawer", "reconcile_count read bindings")]:
        items = index(source)
        begin = extension(payload(items, "treasury.begin_count", "action"), "action")
        reconcile = extension(payload(items, "treasury.reconcile_count", "action"), "action")
        writes = reconcile["writes"]
        band = writes[2]["rule"]["program"]
        if name == "inverted_begin_refusal":
            begin["preconditions"][0]["rule"]["program"]["body"]["lets"][-1]["op"]["fun"] = "eq"
        elif name == "removed_declassification":
            band["body"]["lets"].pop()
            band["body"]["result"] = 7
        elif name == "changed_minor_boundary":
            band["tables"][0]["arms"][1]["pats"][0]["hi"] = "51.00"
        elif name == "wrong_variance_property":
            writes[1]["property"] = "counted"
        elif name == "lost_marking":
            extension(payload(items, DRAWER, "entity"), "object")["properties"]["expected_balance"]["markings"] = []
        elif name == "reusable_shift":
            payload(items, SHIFT, "entity")["objectType"]["consumption"] = "unrestricted"
        elif name == "unapproved_release":
            payload(items, ACCESS, "policy")["rules"].append(json.loads(OVERLAY.read_bytes()))
        elif name == "optional_drawer":
            shift = payload(items, SHIFT, "entity")
            shift["objectType"]["links"][0]["cardinality"]["required"] = False
            extension(shift, "object")["links"]["drawer"]["cardinality"]["required"] = False
        elif name == "substituted_drawer":
            reconcile["slice"][1]["key"]["link"]["link"] = "backup_drawer"
            for assignment in [*writes, *reconcile["preconditions"]]:
                assignment["rule"]["slice"] = reconcile["slice"]
                for rule in assignment.get("payload", {}).values():
                    rule["slice"] = reconcile["slice"]
        mutation = json.dumps(list(items.values()), sort_keys=True, separators=(",", ":")).encode()
        try:
            extract(mutation)
        except ValueError as error:
            require(str(error) == reason, f"{name} failed for wrong reason: {error}")
            digests[name] = hashlib.sha256(mutation).hexdigest()
        else:
            raise ValueError(f"{name} failed to detect {reason}")
    require(len(set(digests.values())) == len(digests), "duplicate treasury controls")
    return digests
