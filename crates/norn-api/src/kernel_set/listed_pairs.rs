use super::{installed_advice, scope_reports, verification_advice};
use crate::refusal::RefusalDiagnostic;
use hegel::{TestCase, generators as gs};
use norn_ir::ArtifactEnvelope;
use norn_testkit::finite;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const PAIRS: &str = "nonTrivialDuplicates";

fn places() -> [Value; 4] {
    [
        json!({}),
        json!({"orgId": "org_demo"}),
        json!({"orgId": "org_demo", "environmentId": "dev"}),
        json!({"orgId": "org_demo", "environmentId": "test"}),
    ]
}

fn record(
    id: usize,
    place: &Value,
    day: bool,
    waived: &[usize],
) -> serde_json::Result<ArtifactEnvelope> {
    let name = format!("demo.T{id:02}");
    let waivers: Vec<_> = waived
        .iter()
        .map(|other| json!({"target": format!("demo.T{other:02}"), "reason": "Independently governed"}))
        .collect();
    serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
        "name": format!("T{id:02}"), "namespace": "demo", "scope": place, "version": "1.0.0",
        "lifecycle": "draft", "provenance": {"source": "authoring_sdk"}, "dependencies": [],
        "payload": {"entityVersion": "2.0", "objectType": {"name": name, "distinctFrom": waivers, "properties": [
            {"id": "a", "type": {"kind": "text"}},
            {"id": "b", "type": {"kind": "text"}},
            {"id": "c", "type": {"kind": if day { "date" } else { "text" }}}
        ]}}
    }))
}

fn told(
    project: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    room: Option<usize>,
) -> Vec<RefusalDiagnostic> {
    verification_advice(scope_reports(project, base, &BTreeSet::new(), room))
}

fn shortened(whole: Vec<RefusalDiagnostic>, mut room: usize) -> Vec<RefusalDiagnostic> {
    whole
        .into_iter()
        .map(|mut row| {
            let Some(witness) = row.witness.as_mut().filter(|found| found["check"] == PAIRS) else {
                return row;
            };
            let Some(pairs) = witness["findings"].as_array_mut() else {
                return row;
            };
            let total = pairs.len();
            pairs.truncate(room);
            let listed = pairs.len();
            room = room.saturating_sub(listed);
            if listed < total {
                let shown = match listed {
                    0 => "none of them are listed".to_owned(),
                    1 => "1 of them is listed".to_owned(),
                    _ => format!("{listed} of them are listed"),
                };
                row.message = format!("structural reported {total} {PAIRS} findings, {shown}");
                witness["total"] = json!(total);
            }
            row
        })
        .collect()
}

#[hegel::test(crate::hegel_cases(128))]
fn all_scopes_share_one_list_of_pairs(tc: TestCase) {
    let size = tc.draw(crate::ints::<usize>(0, 10));
    let places = places();
    let mut project = Vec::new();
    let mut base = Vec::new();
    for id in 0..size {
        let place = tc.draw(gs::sampled_from(&places));
        let waived: Vec<_> = (0..size)
            .filter(|other| *other != id && tc.draw(crate::ints::<u8>(0, 9)) == 0)
            .collect();
        let day = tc.draw(crate::ints::<u8>(0, 4)) == 0;
        let found = record(id, &place, day, &waived);
        assert!(found.is_ok(), "{found:?}");
        if tc.draw(crate::ints::<u8>(0, 3)) == 0 {
            base.extend(found);
        } else {
            project.extend(found);
        }
    }
    let room = tc.draw(gs::sampled_from(vec![0, 1, 2, 3, 5, 8, 13, 45]));
    let whole = told(&project, &base, None);
    assert_eq!(told(&project, &base, Some(room)), shortened(whole, room));
}

#[test]
fn an_installed_set_lists_at_most_one_hundred_pairs() {
    let sizes: Vec<_> = (0..=20)
        .flat_map(|size| (1..=3).map(move |spread| (size, spread)))
        .collect();
    finite::check_property(sizes, |(size, spread)| {
        let set = alike(size, spread).unwrap();
        let found = installed_advice(&set, r#"{"artifactSet":{"base":[]}}"#).unwrap();
        let whole = told(&set, &[], None);
        if spread == 1 {
            let pairs = whole.iter().filter_map(|row| row.witness.as_ref());
            let every: Vec<_> = pairs
                .filter(|found| found["check"] == PAIRS)
                .filter_map(|found| found["findings"].as_array().map(Vec::len))
                .collect();
            let expected = (0..size).sum::<usize>();
            assert_eq!(
                every,
                if expected == 0 {
                    vec![]
                } else {
                    vec![expected]
                }
            );
        }
        assert_eq!(found, shortened(whole, 100));
    });
}

fn alike(size: usize, spread: usize) -> serde_json::Result<Vec<ArtifactEnvelope>> {
    let places = places();
    let turns = places.iter().take(spread).cycle();
    (0..size)
        .zip(turns)
        .map(|(id, place)| record(id, place, false, &[]))
        .collect()
}
