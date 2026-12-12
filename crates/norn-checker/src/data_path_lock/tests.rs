use serde_json::{Value, json};

use super::{DataPathLockfile as Lock, derive_data_path_lockfile, diff_data_path_lockfiles};

fn lock(set: Vec<Value>) -> Lock {
    derive_data_path_lockfile(&serde_json::from_value::<Vec<_>>(Value::Array(set)).unwrap())
}

#[test]
fn deltas_are_monotone_and_lockfiles_canonical() {
    let text = include_str!("../../tests/fixtures/data_path_lock.json");
    let fixture: Value = serde_json::from_str(text).unwrap();
    let base = lock(fixture["baseline"].as_array().unwrap().clone());
    let wire = base.to_json_value().unwrap();
    assert_eq!(Lock::from_json_value(&wire), Ok(base.clone()));
    for (key, forged) in [("digest", "sha256:00"), ("format", "norn.data_path_lock/0")] {
        let mut tampered = wire.clone();
        tampered[key] = Value::from(forged);
        assert!(Lock::from_json_value(&tampered).is_err(), "{key}");
    }
    for case in fixture["cases"].as_array().unwrap() {
        let set = case["set"].as_array().unwrap();
        let candidate = lock(set.clone());
        let reversed: Vec<_> = set.iter().rev().cloned().collect();
        for order in [reversed, [&set[1..], &set[..1]].concat()] {
            assert_eq!(lock(order).digest(), candidate.digest());
        }
        let delta = diff_data_path_lockfiles(&base, &candidate).to_json_value();
        let report = format!("{}: {delta}", case["name"]);
        assert_eq!(delta["verdict"], case["verdict"], "{report}");
        let needles = case["contains"].as_array().unwrap();
        for needle in needles.iter().filter_map(Value::as_str) {
            assert!(report.contains(needle), "{needle} in {report}");
        }
    }
}

fn check_access_delta(set: &[Value], roles: &str, edge: &str) {
    let baseline = lock(set.to_vec());
    assert!(baseline.incomplete.is_empty(), "{:?}", baseline.incomplete);
    for (allowed, expected) in [
        (json!(["reader", "staff"]), "safe"),
        (json!(["reader"]), "narrowed"),
        (json!(["reader", "staff", "guest"]), "review_required"),
    ] {
        let mut next = set.to_vec();
        *next[2]["payload"].pointer_mut(roles).unwrap() = allowed;
        let candidate = lock(next.clone());
        next.reverse();
        assert_eq!(candidate.digest(), lock(next).digest());
        let delta = diff_data_path_lockfiles(&baseline, &candidate).to_json_value();
        assert_eq!(delta["verdict"], expected, "{edge}: {delta}");
        if expected == "review_required" {
            assert!(delta.to_string().contains(edge), "{delta}");
        }
    }
}

#[test]
fn access_changes_follow_the_read_purpose_and_concrete_lineage() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/data_path_lock.json")).unwrap();
    let base = fixture["baseline"].as_array().unwrap();
    let mut set = base.clone();
    let read = "/rules/1/allOf/0/role/anyOf";
    set[2]["payload"]["rules"][1]["allOf"][0]["role"]["anyOf"] = json!(["reader", "staff"]);
    set[2]["payload"]["rules"][1]["actions"] = json!([norn_ir::access::SLICE_READ_ACTION]);
    set[1]["payload"]["sliceReadPolicy"] = json!("explicit_grant");
    set[1]["payload"]["slice"] =
        json!([{"name":"items", "objectType":"acme.Item", "key":{"predicate":{}}}]);
    check_access_delta(&set, read, "slice:acme.Item:acme.Item");
    let mut bound = set.clone();
    bound[1]["payload"]["sliceReadPolicy"] = json!("action_governed");
    bound[1]["payload"]["slice"] = json!([]);
    bound[1]["payload"]["extensions"]["norn.v2/1.0.0"]["action"]["contract"]["bindings"]
        .as_array_mut()
        .unwrap()
        .push(json!({"mode":"pin","name":"other","objectType":"acme.Item"}));
    check_access_delta(&bound, read, "binding:acme.Item");
    let explicit = lock(set.clone());
    assert!(
        explicit
            .paths
            .iter()
            .find(|p| p.sink == "read:acme.Item")
            .unwrap()
            .grants
            .is_empty()
    );
    set[1]["payload"]["slice"] = json!([]);
    set[1]["payload"]["aggregates"] = json!([{"name":"items", "objectType":"acme.Item", "aggregate":{"kind":"count"}, "maxItems":10}]);
    check_access_delta(&set, read, "slice:acme.Item:acme.Item");
    set[1]["payload"]["sliceReadPolicy"] = json!("action_governed");
    let governed = lock(set.clone());
    set[2]["payload"]["rules"][1]["allOf"] = json!([]);
    assert_eq!(governed.digest(), lock(set).digest());

    let mut set = base.clone();
    let mut child = set[0].clone();
    child["artifactId"] = json!("acme.Special.entity");
    child["payload"]
        .as_object_mut()
        .unwrap()
        .remove("extensions");
    child["payload"]["objectType"] =
        json!({"name":"acme.Special", "extends":"acme.Item", "properties":[]});
    set.push(child);
    let rules = set[2]["payload"]["rules"].as_array_mut().unwrap();
    rules[1]["allOf"][0]["role"]["anyOf"] = json!(["reader", "staff"]);
    let mut rule = rules[1].clone();
    rule["ruleId"] = json!("child");
    rule["resourceType"] = json!("acme.Special");
    rule["allOf"][0]["role"]["anyOf"] = json!(["reader"]);
    rules.push(rule);
    check_access_delta(&set, read, "read:acme.Item");
    set[1]["payload"]["sliceReadPolicy"] = json!("explicit_grant");
    for (key, needs_child) in [
        (json!("triggerObject"), false),
        (json!({"predicate":{}}), true),
    ] {
        set[1]["payload"]["slice"] = json!([{"name":"items", "objectType":"acme.Item", "key":key}]);
        let candidate = lock(set.clone());
        let path = candidate
            .paths
            .iter()
            .find(|p| p.sink == "slice:acme.Item:acme.Item")
            .unwrap();
        assert_eq!(
            path.grants
                .first()
                .unwrap()
                .conditions
                .contains("resourceType = acme.Special"),
            needs_child
        );
    }
}

#[test]
fn generic_read_governance_requires_review_even_when_only_removed() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/data_path_lock.json")).unwrap();
    let templates: Value = serde_json::from_str(include_str!(
        "../../../norn-authz/tests/fixtures/entitlement_templates.json"
    ))
    .unwrap();
    let derive = |rules| {
        let mut set = fixture["baseline"].as_array().unwrap().clone();
        set[2]["payload"]["rules"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        set[2]["payload"]["genericRules"] = rules;
        let result = lock(set);
        assert!(result.incomplete.is_empty(), "{:?}", result.incomplete);
        result
    };
    let owner = json!([templates["ownerOnly"]]);
    let baseline = derive(owner.clone());
    for (rules, expected) in [
        (owner, "safe"),
        (json!([templates["none"]]), "review_required"),
        (json!([]), "review_required"),
    ] {
        let delta = diff_data_path_lockfiles(&baseline, &derive(rules));
        assert_eq!(delta.verdict().as_str(), expected, "{delta:?}");
        if expected == "review_required" {
            for sink in ["read:acme.Item", "view:acme.items.p"] {
                let change = delta.changes.iter().find(|c| c.path_id.ends_with(sink));
                let change = change.unwrap_or_else(|| panic!("{sink}: {delta:?}"));
                assert_eq!(change.verdict().as_str(), expected);
                assert!(change.narrowed.is_empty(), "{change:?}");
                assert!(change.review.join(" ").contains("generic rules sha256:"));
            }
        }
    }
}
