use super::{Test, fields, report};
use serde_json::{Value, json};

fn branched_workflow(
    name: &str,
    prefix: &str,
    lengths: &[usize],
    reversed: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let start = format!("{prefix}_start");
    let end = format!("{prefix}_end");
    let status = format!("{prefix}_status");
    let mut states = vec![json!({"value":start}), json!({"value":end})];
    let mut transitions = Vec::new();
    let mut finishes = Vec::new();
    for (branch, len) in lengths.iter().copied().enumerate() {
        let mut from = start.clone();
        for step in 0..len {
            let to = format!("{prefix}_{branch}_{step}");
            states.push(json!({"value":to}));
            transitions.push(json!({"id":format!("enter_{to}"),"from":[from],"to":to}));
            from = to;
        }
        finishes.push(json!({"id":format!("finish_{from}"),"from":[from],"to":end}));
    }
    let mut item = fields(name, prefix, 3);
    let properties = item["objectType"]["properties"]
        .as_array_mut()
        .ok_or("properties")?;
    properties.push(json!({"id":status,"type":{"kind":"enum","values":states}}));
    if reversed {
        finishes.reverse();
        properties.reverse();
    }
    transitions.extend(finishes);
    item["objectType"]["lifecycles"] =
        json!([{"property":status,"initial":[start],"terminal":[end],"transitions":transitions}]);
    Ok(item)
}

#[test]
fn parallel_branch_workflows_match_exact_despite_renamed_and_reordered_edges() -> Test {
    for (left_name, right_name, left_reversed) in [
        ("alpha.Workflow", "beta.Process", false),
        ("alpha.Process", "beta.Workflow", true),
    ] {
        let left = branched_workflow(left_name, "left", &[1; 8], left_reversed)?;
        let right = branched_workflow(right_name, "right", &[1; 8], !left_reversed)?;
        let expected = json!([{
            "kind": "candidate_exact",
            "leftId": left_name,
            "rightId": right_name,
            "similarityBps": 10_000,
            "waived": false
        }]);
        assert_eq!(report(&left, &right, false)?, expected);
        assert_eq!(report(&right, &left, false)?, expected);
    }
    Ok(())
}

#[test]
fn unequal_branch_lengths_do_not_report_peer_or_base_duplicates() -> Test {
    for (left, right) in [
        (
            branched_workflow("alpha.Balanced", "left", &[4, 4], false)?,
            branched_workflow("beta.Skewed", "right", &[1, 7], false)?,
        ),
        (
            branched_workflow("alpha.Skewed", "right", &[1, 7], false)?,
            branched_workflow("beta.Balanced", "left", &[4, 4], false)?,
        ),
    ] {
        for installed in [false, true] {
            assert_eq!(report(&left, &right, installed)?, json!([]));
            assert_eq!(report(&right, &left, installed)?, json!([]));
        }
    }
    Ok(())
}
