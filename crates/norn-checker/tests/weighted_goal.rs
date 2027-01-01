use norn_checker::goal::weighted_score;
use norn_ir::v2::goal::GoalIr;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const GOAL: &str = "/2/payload/extensions/norn.v2~11.0.0/goals/0";
const ADMITTED: &[(String, String)] = &[];
const TRIP: &str = "/1/payload/extensions/norn.v2~11.0.0";

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn declared() -> Test<Value> {
    Ok(json!([
        serde_json::from_str::<Value>(include_str!("fixtures/v2/weighted_goal/markings.json"))?,
        serde_json::from_str::<Value>(include_str!("fixtures/v2/weighted_goal/trip.json"))?,
        serde_json::from_str::<Value>(include_str!("fixtures/v2/weighted_goal/desk.json"))?,
    ]))
}

fn codes(doc: Value) -> Test<Vec<(String, String)>> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(doc)?;
    Ok(norn_checker::v2_ext::check(&artifacts, &[])
        .into_iter()
        .map(|found| (found.code.as_str().to_owned(), found.message))
        .collect())
}

fn changed(pointer: &str, value: Value) -> Test<Vec<(String, String)>> {
    let mut doc = declared()?;
    *doc.pointer_mut(pointer).ok_or("no such member")? = value;
    codes(doc)
}

#[test]
fn a_weighted_goal_is_admitted_only_over_declared_laws_measures_units_and_bounds() -> Test {
    assert_eq!(codes(declared()?)?.as_slice(), ADMITTED);
    for (member, value, said) in [
        ("/constraints/0/law", json!("ops.missing"), "no row law"),
        ("/constraints/0/on", json!("ops.Other"), "no row law"),
        ("/objectives/0/view", json!("ops.missing"), "no single view"),
        (
            "/objectives/0/column",
            json!("missing"),
            "not one count or sum",
        ),
        ("/objectives/0/unit", json!("USD"), "not measured in USD"),
        (
            "/objectives/1/unit",
            json!("h"),
            "not one count or sum in h",
        ),
        ("/objectives/0/per", json!("0"), "per is a positive amount"),
        ("/objectives/0/per", json!("-1"), "per is a positive amount"),
        ("/objectives/0/weight", json!(11), "outside 0 to 10"),
        ("/objectives/0/minWeight", json!(5), "outside 5 to 10"),
        ("/objectives/0/maxWeight", json!(1001), "at most 1000"),
        ("/objectives/0/weight", json!(1.5), "does not decode"),
        ("/objectives/1/id", json!("takings"), "declared twice"),
        ("/objectives", json!([]), "1 to 8 objectives"),
        ("/goalId", Value::Null, "does not decode"),
    ] {
        let found = changed(&format!("{GOAL}{member}"), value)?;
        assert!(
            found
                .iter()
                .any(|(code, message)| code == "v2.core.admit" && message.contains(said)),
            "{member}: {found:?}"
        );
    }
    for (member, value) in [
        ("/views/0/groupBy", json!(["ref"])),
        ("/views/0/select/1/value/fun", json!("max")),
    ] {
        let mut doc = declared()?;
        let (parent, name) = member.rsplit_once('/').ok_or("member")?;
        doc.pointer_mut(&format!("{TRIP}{parent}"))
            .and_then(Value::as_object_mut)
            .ok_or(parent)?
            .insert(name.to_owned(), value);
        let found = codes(doc)?;
        assert!(
            found
                .iter()
                .any(|(_, message)| message.contains("not one count or sum")),
            "{member}: {found:?}"
        );
    }
    Ok(())
}

#[test]
fn a_weighted_goal_answers_under_the_access_of_every_objective() -> Test {
    let mut wider = declared()?[2].clone();
    wider["artifactId"] = json!("ops.floor.policy");
    wider["name"] = json!("floor");
    wider["payload"]["policyId"] = json!("ops.floor");
    wider["payload"]["extensions"] = json!({});
    let mut doc = declared()?;
    doc.as_array_mut().ok_or("set")?.push(wider);
    assert_eq!(codes(doc.clone())?.as_slice(), ADMITTED);
    *doc.pointer_mut(&format!("{GOAL}/access")).ok_or("access")? = json!("ops.floor");
    let flows = codes(doc)?
        .into_iter()
        .filter(|(code, message)| {
            code == "v2.ifc.flow" && message.contains("the combined score answers under ops.floor")
        })
        .count();
    assert_eq!(flows, 3);
    Ok(())
}

#[test]
fn a_weighted_goal_names_no_law_over_data_its_access_reveals_to_nobody() -> Test {
    let mut doc = declared()?;
    let read = format!("{TRIP}/laws/0/program/body/lets/0/op/path/property");
    assert_eq!(doc.pointer(&read), Some(&json!("stops")));
    let marked = doc
        .pointer_mut(&format!("{TRIP}/object/properties/stops"))
        .and_then(Value::as_object_mut)
        .ok_or("stops")?;
    marked.insert("markings".to_owned(), json!(["ops.private"]));
    assert_eq!(codes(doc.clone())?.as_slice(), ADMITTED);
    doc.pointer_mut("/2/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("rules")?
        .retain(|rule| rule["ruleId"] != "reveal_clerk");
    let found = codes(doc)?;
    assert!(
        found
            .iter()
            .any(|(code, message)| code == "v2.ifc.flow" && message.contains("law ops.some_stops")),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn a_weighted_goal_counts_the_markings_of_every_type_its_law_can_reach() -> Test {
    let choices = [false, true];
    let domain = choices
        .into_iter()
        .flat_map(|marked| choices.map(|revealed| (marked, revealed)));
    norn_testkit::finite::check_oracle(domain, |(marked, revealed)| {
        let mut doc = declared()?;
        let path = format!("{TRIP}/laws/0/program/body/lets/0/op/path");
        *doc.pointer_mut(&path).ok_or("path")? =
            json!({"alias": "trip", "hops": ["place"], "property": "floor"});
        doc.pointer_mut("/1/payload/objectType")
            .and_then(Value::as_object_mut)
            .ok_or("type")?
            .insert(
                "links".to_owned(),
                json!([{"id": "place", "target": "ops.Place",
                    "cardinality": {"from": "many", "to": "one"}}]),
            );
        let floor = json!([{"id": "floor", "type": {"kind": "integer"}}]);
        let marks = if marked {
            json!(["ops.private"])
        } else {
            json!([])
        };
        let places = [
            json!({"name": "ops.Place", "properties": floor}),
            json!({"name": "ops.Vault", "extends": "ops.Place", "properties": [],
                "markings": marks}),
        ];
        for (at, object) in places.into_iter().enumerate() {
            let mut held = declared()?[0].clone();
            held["artifactId"] = json!(format!("ops.place-{at}.entity"));
            held["name"] = json!(format!("place-{at}"));
            held["payload"] = json!({"entityVersion": "2.0", "objectType": object});
            doc.as_array_mut().ok_or("set")?.push(held);
        }
        if !revealed {
            doc.pointer_mut("/2/payload/rules")
                .and_then(Value::as_array_mut)
                .ok_or("rules")?
                .retain(|rule| rule["ruleId"] != "reveal_clerk");
        }
        let found = codes(doc)?;
        let refused = found
            .iter()
            .any(|(code, message)| code == "v2.ifc.flow" && message.contains("law ops.some_stops"));
        assert_eq!(
            refused,
            marked && !revealed,
            "{marked} {revealed} {found:?}"
        );
        Ok(())
    })
}

#[test]
fn live_weights_stay_inside_their_bounds_and_score_exactly() -> Test {
    let raw = declared()?.pointer(GOAL).ok_or("no goal")?.clone();
    let goal: GoalIr = serde_json::from_value(raw)?;
    let score = |weights: &[u16], values: &[Value]| {
        let terms: Vec<_> = goal
            .objectives
            .iter()
            .zip(weights)
            .zip(values)
            .map(|((objective, weight), value)| (objective, *weight, value))
            .collect();
        weighted_score(&terms)
    };
    let values = [json!("150.00"), json!("120"), json!(2)];
    let scored = score(&[4, 3, 1], &values).ok_or("score")?;
    assert_eq!(scored.contributions, ["0.600000", "-6.000000", "0.285714"]);
    assert_eq!(scored.score, "-5.114286");
    assert_eq!(
        score(&[4, 3, 1], &[Value::Null, json!("1"), json!(2)]),
        None
    );
    crate::checker_fixture::hegel(128, |tc| {
        let weight = tc.draw(gs::integers::<u16>().max_value(20));
        let drawn = goal.weights(&BTreeMap::from([("takings".to_owned(), weight)]));
        assert_eq!(drawn.is_ok(), weight <= 10);
        let minutes = tc.draw(gs::integers::<i64>().min_value(0).max_value(1_000_000));
        let zero = json!(0);
        let alone = score(
            &[0, 1, 0],
            &[zero.clone(), json!(minutes.saturating_mul(60)), zero],
        );
        let expected = if minutes == 0 {
            "0.000000".to_owned()
        } else {
            format!("-{minutes}.000000")
        };
        assert_eq!(alone.map(|scored| scored.score), Some(expected));
    });
    for refused in [
        BTreeMap::from([("missing".to_owned(), 1)]),
        ["takings", "driving", "served"]
            .map(|id| (id.to_owned(), 0))
            .into(),
    ] {
        assert!(goal.weights(&refused).is_err());
    }
    Ok(())
}
