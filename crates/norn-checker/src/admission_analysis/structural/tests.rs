mod branches;
mod correspondence;
mod keys;

use norn_ir::EntityRootV2;
use serde_json::{Value, json};

use super::{Graph, Index, Shape, gather};
use crate::ints;
use norn_testkit::hegel::{TestCase, generators as gs};

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_shorter_list_keeps_the_first_open_pairs_the_count_and_every_error() {
    norn_testkit::assert_hegel(256, |tc: TestCase| {
        let size = tc.draw(ints::<usize>(0, 24));
        let pairs: Vec<Result<Option<Value>, String>> = (0..size)
            .map(|id| match tc.draw(ints::<u8>(0, 40)) {
                0 => Err(format!("pair {id}")),
                1..=6 => Ok(None),
                7..=16 => Ok(Some(
                    json!({"id":id,"waived":true,"waiverReason":"Kept apart"}),
                )),
                17..=20 => Ok(Some(json!({"id":id,"waived":true,"waiverReason":" "}))),
                21..=24 => Ok(Some(json!({"id":id,"waived":true}))),
                _ => Ok(Some(json!({"id":id,"waived":false}))),
            })
            .collect();
        let room = tc.draw(gs::sampled_from(vec![0, 1, 2, 5, 24]));
        let whole = gather(pairs.iter().cloned(), None);
        let short = gather(pairs.iter().cloned(), Some(room));
        let first = pairs.iter().find_map(|pair| pair.as_ref().err());
        assert_eq!(whole.as_ref().err(), first);
        assert_eq!(short.as_ref().err(), first);
        let (Ok((whole, total)), Ok((short, count))) = (whole, short) else {
            return;
        };
        let every: Vec<_> = pairs.iter().flatten().flatten().cloned().collect();
        assert_eq!(whole, every);
        let open: Vec<_> = every
            .into_iter()
            .filter(|row| {
                let reason = row.get("waiverReason").and_then(Value::as_str);
                row["waived"] == false || reason != Some("Kept apart")
            })
            .collect();
        assert_eq!((total, count), (open.len(), open.len()));
        assert_eq!(short, open.into_iter().take(room).collect::<Vec<_>>());
    });
}

fn fields(name: &str, prefix: &str, size: usize) -> Value {
    let columns = (0..size)
        .map(|i| json!({"id":format!("{prefix}{i}"),"type":{"kind":"text"}}))
        .collect::<Vec<_>>();
    json!({"entityVersion":"2.0","objectType":{"name":name,"properties":columns}})
}

#[test]
fn buckets_match_all_pairs_including_threshold_and_mixed_refinements() -> Test {
    let mut index = Index::default();
    for size in [3, 4, 8, 9, 10, 11, 12, 19, 20, 21] {
        for variant in 0..5 {
            let name = format!("app.Type{size}V{variant}");
            let mut item = fields(&name, "p", size);
            if variant == 1 {
                item["objectType"]["properties"][0]["type"] = json!({"kind":"date"});
            }
            if variant >= 2 {
                let properties = (0..size)
                    .take(if variant == 2 { 1 } else { size })
                    .map(|i| {
                        (
                            format!("p{i}"),
                            json!({"type":{"kind":"text","maxBytes":16}}),
                        )
                    })
                    .collect::<serde_json::Map<_, _>>();
                item["extensions"] = json!({"norn.v2/1.0.0":{"object":{"properties":properties}}});
            }
            index.include(&serde_json::from_value(item)?, variant == 4);
        }
    }
    let mut expected = Vec::new();
    let mut remaining = index.candidates.iter();
    while let Some((name, object)) = remaining.next() {
        for (base, (target, peer)) in remaining
            .clone()
            .map(|pair| (false, pair))
            .chain(index.base.iter().map(|pair| (true, pair)))
        {
            if let Some(row) = object.compare(name, peer, target, base)? {
                expected.push(row);
            }
        }
    }
    assert!(expected.iter().any(|row| row["similarityBps"] == 9000));
    assert_eq!(index.report(None)["nonTrivialDuplicates"], json!(expected));
    Ok(())
}

fn report(a: &Value, b: &Value, base: bool) -> Result<Value, Box<dyn std::error::Error>> {
    let mut index = Index::default();
    for (definition, installed) in [(a, false), (b, base)] {
        let root: EntityRootV2 = serde_json::from_value(definition.clone())?;
        index.include(&root, installed);
    }
    let report = index.report(None);
    assert_eq!(report["status"], "complete", "{report}");
    Ok(report["nonTrivialDuplicates"].clone())
}

#[test]
fn exact_pairs_ignore_names_and_order_but_keep_keys_and_typed_widths() -> Test {
    let make = |name: &str, label: &str, limit: usize, primary: &str| {
        let mut root = fields(name, label, 3);
        root["objectType"]["identity"] = json!([{"name":"lookup","properties":[primary]}]);
        root["extensions"] = json!({"norn.v2/1.0.0":{"object":{
        "name":name,"presentation":{"title":name},"properties":{
            (format!("{label}0")):{"type":{"kind":"text","maxBytes":limit}},
            (format!("{label}1")):{"type":{"kind":"text","maxBytes":8}},
            (format!("{label}2")):{"type":{"kind":"text","maxBytes":64}}
        }}}});
        root
    };
    let a = make("alpha.First", "key", 32, "key0");
    let mut b = make("beta.Second", "slot", 32, "slot0");
    b["objectType"]["properties"]
        .as_array_mut()
        .ok_or("properties")?
        .reverse();
    let result = report(&b, &a, false)?;
    assert_eq!(
        result,
        json!([{"kind":"candidate_exact","leftId":"alpha.First","rightId":"beta.Second","similarityBps":10_000,"waived":false}])
    );
    assert_eq!(result, report(&a, &b, false)?);
    for other in [
        make("beta.Other", "x", 33, "x0"),
        make("beta.Other", "x", 32, "x1"),
    ] {
        assert_eq!(report(&a, &other, false)?, json!([]));
    }
    Ok(())
}

#[test]
fn raw_entity_and_v2_compare_the_shared_shape_only_when_one_lacks_typed_details() -> Test {
    let mut typed = fields("app.Invoice", "slot", 3);
    typed["extensions"] = json!({"norn.v2/1.0.0":{"object":{
        "properties":{"slot0":{"type":{"kind":"text","maxBytes":16}}}
    }}});
    let mut raw = fields("base.Material", "field", 3);
    raw["mutationAuthority"] = json!({"kind":"generic_action"});
    let base = report(&typed, &raw, true)?;
    assert_eq!(base[0]["kind"], "base_duplicate");
    assert_eq!(base[0]["comparisonBasis"], "entity_ir");
    assert_eq!(report(&raw, &typed, false)?[0]["kind"], "candidate_exact");
    raw["objectType"]["properties"][0]["type"] = json!({"kind":"date"});
    assert_eq!(report(&typed, &raw, true)?, json!([]));
    Ok(())
}

#[test]
fn unknown_member_details_cannot_erase_two_incompatible_typed_fields() -> Test {
    let partial = |name: &str, width: u32| {
        let mut item = fields(name, "key", 3);
        let spec = json!({"type":{"kind":"text","maxBytes":width}});
        item["extensions"] = json!({"norn.v2/1.0.0":{"object":{
            "properties":{"key0":spec,"key1":spec}
        }}});
        item
    };
    let a = partial("sales.Item", 32);
    let b = partial("procurement.Item", 32);
    let c = partial("inventory.Item", 64);
    assert_eq!(report(&a, &b, false)?[0]["comparisonBasis"], "entity_ir");
    assert_eq!(report(&a, &c, false)?, json!([]));
    assert_eq!(report(&c, &a, true)?, json!([]));
    Ok(())
}

#[test]
fn waivers_are_peer_symmetric_but_an_installed_type_cannot_waive_a_copy() -> Test {
    let a = fields("alpha.First", "value", 4);
    let mut b = fields("beta.Second", "other", 4);
    b["objectType"]["distinctFrom"] =
        json!([{"target":"alpha.First","reason":"  Owners and retention rules differ.  "}]);
    let peers = report(&a, &b, false)?;
    assert_eq!(
        peers[0]["waiverReason"],
        "Owners and retention rules differ."
    );
    assert_eq!(peers[0]["waived"], true);
    let base = report(&a, &b, true)?;
    assert_eq!(base[0]["kind"], "base_duplicate");
    assert_eq!(base[0]["waived"], false);
    assert_eq!(report(&b, &a, true)?[0]["waived"], true);
    for (target, reason) in [
        ("alpha.First", "  "),
        ("alpha.First", "a separate, different custom object"),
        ("beta.Second", "self"),
        ("elsewhere.Third", "other pair"),
    ] {
        b["objectType"]["distinctFrom"] = json!([{"target":target,"reason":reason}]);
        assert_eq!(report(&a, &b, false)?[0]["waived"], false);
    }
    b["objectType"]["extends"] = json!("alpha.First");
    assert_eq!(report(&b, &a, true)?, json!([]));
    Ok(())
}

#[test]
fn large_renames_and_near_matches_keep_member_multiplicity_and_the_contract() -> Test {
    let small = fields("sample.Small", "a", 2);
    assert_eq!(
        report(&small, &fields("sample.Key", "b", 2), false)?,
        json!([])
    );
    let large = fields("sample.Large", "p", 160);
    let mut near = fields("sample.Similar", "q", 159);
    assert_eq!(
        report(&large, &fields("sample.Clone", "z", 160), false)?[0]["kind"],
        "candidate_exact"
    );
    assert_eq!(report(&near, &large, false)?[0]["kind"], "candidate_near");
    assert_eq!(report(&near, &large, true)?[0]["kind"], "base_duplicate");
    near["objectType"]["immutable"] = json!(true);
    assert_eq!(report(&near, &large, true)?, json!([]));
    assert_eq!(
        report(
            &fields("sample.Odd", "f", 4),
            &fields("sample.Even", "g", 5),
            false
        )?,
        json!([])
    );
    Ok(())
}

#[test]
fn state_machine_spelling_is_local_but_its_direction_and_endpoints_matter() -> Test {
    let machine = |name: &str, first: &str, last: &str, reversed: bool| {
        let (from, to) = if reversed {
            (last, first)
        } else {
            (first, last)
        };
        json!({"entityVersion":"2.0","objectType":{"name":name,
          "properties":[{"id":"status","type":{"kind":"enum","values":[{"value":first},{"value":last}]}}],
          "lifecycles":[{"property":"status","initial":[first],"terminal":[last],
            "transitions":[{"id":format!("enter_{last}"),"from":[from],"to":to}]}]}})
    };
    let left = machine("first.Request", "draft", "accepted", false);
    let right = machine("second.Form", "waiting", "approved", false);
    assert_eq!(report(&left, &right, false)?[0]["kind"], "candidate_exact");
    assert_eq!(
        report(
            &left,
            &machine("second.Form", "waiting", "approved", true),
            false
        )?,
        json!([])
    );
    Ok(())
}

fn cycle(successors: &[usize]) -> Result<Shape, String> {
    let mut graph = Graph::default();
    for _ in successors {
        graph.node(&json!("item"));
    }
    for (from, &to) in successors.iter().enumerate() {
        graph.edge(from, to, "next")?;
    }
    graph.finish()
}

#[test]
fn exact_matching_requires_edge_correspondence_even_when_neighborhoods_match() -> Test {
    let ring = cycle(&[1, 2, 3, 4, 5, 0])?;
    let renamed = cycle(&[3, 4, 5, 2, 0, 1])?;
    let triangles = cycle(&[1, 2, 0, 4, 5, 3])?;
    assert_eq!(ring.similarity(&triangles), 10_000);
    assert_eq!(ring.comparison(&renamed)?, (10_000, true));
    let (score, exact) = ring.comparison(&triangles)?;
    assert!(!exact);
    assert!(score < 9_000);
    let long = cycle(&(1..192).chain([0]).collect::<Vec<_>>())?;
    let split = cycle(
        &(1..96)
            .chain([0])
            .chain(97..192)
            .chain([96])
            .collect::<Vec<_>>(),
    )?;
    assert_eq!(long.comparison(&split)?, (0, false));
    assert_eq!(split.comparison(&long)?, (0, false));
    Ok(())
}
