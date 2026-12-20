use super::{Test, fields, report};
use serde_json::{Value, json};

fn numbered(name: &str, fields_order: &[&str], pattern: &str) -> Value {
    let mut root = fields(name, "key", 3);
    root["objectType"]["properties"][1]["constraints"] = json!({"maxLength":8});
    root["objectType"]["properties"][2]["constraints"] = json!({"maxLength":16});
    root["objectType"]["identity"] = json!([{"name":"serial","properties":["key0"],"namingSeries":{
        "pattern":pattern,"timezone":"UTC","scopeFields":fields_order,"resetPolicy":"month","gapPolicy":"gapless_within_commit"
    }}]);
    root
}

#[test]
fn naming_series_tracks_ordered_pattern_references_and_unordered_scope() -> Test {
    let left = numbered(
        "sales.Invoice",
        &["key1", "key2"],
        "INV-{key1}-{key2}-{MM}-{#####}",
    );
    let right = numbered(
        "hr.Reminder",
        &["key2", "key1"],
        "INV-{key1}-{key2}-{MM}-{#####}",
    );
    let mut renamed: Value = serde_json::from_str(&right.to_string().replace("key", "slot"))?;
    assert_eq!(
        report(&left, &renamed, false)?[0]["kind"],
        "candidate_exact"
    );
    for pattern in [
        "INV-{slot2}-{slot1}-{MM}-{#####}",
        "INV-{slot1}-{slot2}-{MM}-{##}",
        "INV-{slot1}-{slot2}-{YYYY}-{#####}",
    ] {
        renamed["objectType"]["identity"][0]["namingSeries"]["pattern"] = json!(pattern);
        assert_eq!(report(&left, &renamed, false)?, json!([]));
    }
    Ok(())
}

#[test]
fn normalization_steps_stay_with_their_part_of_the_ordered_key() -> Test {
    let mut left = fields("crm.Contact", "key", 3);
    left["objectType"]["identity"] = json!([{"name":"lookup","properties":["key0","key1"],"rule":{
        "normalize":[{"property":"key0","steps":["nfkc","trim","lowercase"]},{"property":"key1","steps":["trim"]}],
        "matchPolicy":"party.name_exact"
    }}]);
    let mut copy: Value = serde_json::from_str(&left.to_string().replace("key", "field"))?;
    copy["objectType"]["name"] = json!("sales.Buyer");
    let rule = &mut copy["objectType"]["identity"][0]["rule"];
    rule["normalize"]
        .as_array_mut()
        .ok_or("normalization")?
        .reverse();
    assert_eq!(report(&left, &copy, false)?[0]["kind"], "candidate_exact");
    for (slot, changed) in [
        ("properties", json!(["field1", "field0"])),
        ("rule", json!({})),
        ("rule", json!({"matchPolicy":"other.match"})),
    ] {
        let mut wrong = copy.clone();
        wrong["objectType"]["identity"][0][slot] = changed;
        assert_eq!(report(&left, &wrong, false)?, json!([]));
    }
    copy["objectType"]["identity"][0]["rule"]["normalize"][1]["steps"] =
        json!(["trim", "nfkc", "lowercase"]);
    assert_eq!(report(&left, &copy, false)?, json!([]));
    Ok(())
}
