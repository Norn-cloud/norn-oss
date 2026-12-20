use super::super::{Graph, Shape};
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
    let property = format!("{prefix}_status");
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
    properties.push(json!({"id":property,"type":{"kind":"enum","values":states}}));
    if reversed {
        finishes.reverse();
        properties.reverse();
    }
    transitions.extend(finishes);
    item["objectType"]["lifecycles"] =
        json!([{"property":property,"initial":[start],"terminal":[end],"transitions":transitions}]);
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

const SIX_CYCLE: &[usize] = &[1, 2, 3, 4, 5, 0];
const REMAPPED_SIX_CYCLE: &[usize] = &[3, 4, 5, 2, 0, 1];
const TWO_TRIANGLES: &[usize] = &[1, 2, 0, 4, 5, 3];
const REMAPPED_TWO_TRIANGLES: &[usize] = &[3, 0, 4, 1, 5, 2];

fn hub_spokes_and_cycles(cycles: [&[usize]; 2], hub_first: bool) -> Result<Shape, String> {
    let mut graph = Graph::default();
    for successors in cycles {
        let hub = hub_first.then(|| graph.node(&json!("hub")));
        let ring: Vec<_> = successors
            .iter()
            .map(|_| graph.node(&json!("ring")))
            .collect();
        let hub = hub.unwrap_or_else(|| graph.node(&json!("hub")));
        for (&from, &index) in ring.iter().zip(successors) {
            let to = *ring.get(index).ok_or("missing cycle target")?;
            graph.edge(hub, from, "ring")?;
            graph.edge(from, to, "next")?;
        }
        for _ in 0..8 {
            let leaf = graph.node(&json!("spoke"));
            graph.edge(hub, leaf, "spoke")?;
        }
    }
    graph.finish()
}

#[test]
fn swapped_hub_cycles_behind_symmetric_spokes_match_exact_in_both_directions() -> Test {
    let left = hub_spokes_and_cycles([SIX_CYCLE, TWO_TRIANGLES], true)?;
    let right = hub_spokes_and_cycles([REMAPPED_TWO_TRIANGLES, REMAPPED_SIX_CYCLE], false)?;
    assert_eq!(left.similarity(&right), 10_000);
    assert_eq!(left.comparison(&right)?, (10_000, true));
    assert_eq!(right.comparison(&left)?, (10_000, true));
    Ok(())
}

#[test]
fn mismatched_hub_cycles_behind_symmetric_spokes_reject_without_exhaustion() -> Test {
    let mixed = hub_spokes_and_cycles([SIX_CYCLE, TWO_TRIANGLES], true)?;
    let all_triangles = hub_spokes_and_cycles([TWO_TRIANGLES, REMAPPED_TWO_TRIANGLES], false)?;
    let all_rings = hub_spokes_and_cycles([SIX_CYCLE, REMAPPED_SIX_CYCLE], false)?;
    for wrong in [all_triangles, all_rings] {
        assert_eq!(mixed.similarity(&wrong), 10_000);
        assert_eq!(mixed.comparison(&wrong)?, (0, false));
        assert_eq!(wrong.comparison(&mixed)?, (0, false));
    }
    Ok(())
}
