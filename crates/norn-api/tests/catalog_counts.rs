#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "catalog count correspondence"
)]

use super::hosted_read::Mapping;
use super::query_support::governed::GovernedCommit as _;
use super::query_support::{CLOCK, TYPE, object_type};
use crate::cell_fixture::{demo_scope as physical, dev_host, put_row, query_scope};
use hegel::generators as gs;
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::get_object_query;
use norn_api::objects::NornQueryTotal;
use norn_api::refusal::Refusal;
use norn_api::routes::object_counts;
use norn_cell::HostStore;
use norn_cell::engine::NativeEngine;
use norn_ir::RuntimeValue as V;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const OTHER: &str = "demo.Other";
const CALLER: &str = "caller";

#[derive(Default)]
struct Grants {
    collections: BTreeSet<String>,
    population: BTreeSet<String>,
    values: BTreeSet<String>,
    sources: BTreeSet<String>,
}

impl Authorizer for Grants {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, req: &ReadRequest<'_>) -> Result<(), Refusal> {
        let res = req.access.resource();
        let id = res.id.as_str();
        let allowed = req.access.principal().subject_id == CALLER
            && if id == res.object_type {
                req.capability == ReadCapability::Population && self.collections.contains(id)
            } else {
                match req.capability {
                    ReadCapability::Population => self.population.contains(id),
                    ReadCapability::Values => self.values.contains(id),
                    ReadCapability::Sources => self.sources.contains(id),
                }
            };
        let deny = || Err(Refusal::invalid("private policy diagnostic"));
        if allowed { Ok(()) } else { deny() }
    }
}

fn typed(name: &str) -> norn_ir::ObjectTypeDef {
    let mut enc = serde_json::to_value(object_type()).unwrap();
    enc["name"] = json!(name);
    for prop in enc["properties"].as_array_mut().unwrap() {
        prop["constraints"] = json!({"nullable": true});
    }
    serde_json::from_value(enc).unwrap()
}

fn host(rows: &[(&str, String)], grants: Grants) -> DevHost<NativeEngine> {
    revision_host(rows, grants, 0)
}

fn revision_host(rows: &[(&str, String)], grants: Grants, revisions: u64) -> DevHost<NativeEngine> {
    let types = [typed(TYPE), typed(OTHER)];
    let model = norn_cell::Model::from_definitions(&types, &[]).unwrap();
    let artifacts: Vec<_> = types
        .iter()
        .map(|object| {
            let name = object.name.as_str();
            json!({"irVersion":"0.1","artifactId":format!("{name}.entity"),"kind":"entity","namespace":"demo","name":name.trim_start_matches("demo."),"version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object}})
        })
        .collect();
    let key = physical().key();
    let set = serde_json::to_string(&artifacts).unwrap();
    let retained = crate::cell_fixture::retained(set, "synthetic-catalog-counts", CLOCK);
    let engine = NativeEngine::open_in_memory().unwrap();
    let mut store = HostStore::provision_definitions(engine, model, &retained, &key).unwrap();
    if !rows.is_empty() {
        let writes = rows
            .iter()
            .map(|(ty, id)| put_row(ty, id, [("occurred_at", V::from("2026-07-10T12:00:00Z"))]))
            .collect();
        store
            .commit(&crate::cell_fixture::writes(key, CLOCK, writes))
            .unwrap();
    }
    for step in 1..=revisions {
        let row = put_row(
            TYPE,
            "sample",
            [
                ("occurred_at", V::from("2026-07-10T12:00:00Z")),
                ("metal", V::from("silver")),
            ],
        );
        store
            .commit(&crate::cell_fixture::writes(
                physical().key(),
                CLOCK + step,
                vec![row],
            ))
            .unwrap();
    }
    dev_host(store, physical(), grants).expect("host")
}

fn rows() -> impl gs::PrintableGenerator<Vec<(bool, bool)>> {
    gs::vecs(norn_testkit::hegel::tuples!(gs::booleans(), gs::booleans())).max_size(8)
}

#[hegel::test(crate::hegel_cases(96))]
fn a_count_is_the_lists_total_and_an_unlistable_type_has_none(tc: hegel::TestCase) {
    let a = tc.draw(rows());
    let b = tc.draw(rows());
    let listable = tc.draw(norn_testkit::hegel::tuples!(gs::booleans(), gs::booleans()));
    let bound = tc.draw(crate::ints::<usize>(1, 9));
    let anonymous = tc.draw(gs::booleans());
    let foreign = tc.draw(gs::booleans());
    let mut grants = Grants::default();
    let mut stored = Vec::new();
    let mut visible = BTreeMap::from([(TYPE, 0_u64), (OTHER, 0_u64)]);
    for (ty, prefix, held, list) in [(TYPE, "A", &a, listable.0), (OTHER, "B", &b, listable.1)] {
        if list {
            grants.collections.insert(ty.to_owned());
        }
        for (index, (pop, vals)) in held.iter().enumerate() {
            let id = format!("{prefix}-{index:02}");
            if *pop {
                grants.population.insert(id.clone());
                *visible.get_mut(ty).unwrap() += 1;
            }
            if *vals {
                grants.values.insert(id.clone());
            }
            stored.push((ty, id));
        }
    }
    let cell = host(&stored, grants);
    let scope = query_scope(
        Some(if foreign { "org_foreign" } else { "org_demo" }),
        Some("dev"),
    );
    let actor = (!anonymous).then_some(CALLER);
    let counts = object_counts(&cell, &scope, actor, &Mapping, bound).unwrap();
    let limit = u64::try_from(bound).unwrap();
    for (ty, list) in [(TYPE, listable.0), (OTHER, listable.1)] {
        let expected = (list && !anonymous && !foreign).then(|| {
            let seen = visible[ty];
            NornQueryTotal {
                count: seen.min(limit),
                approximate: seen > limit,
            }
        });
        assert_eq!(counts.get(ty).copied(), expected, "{ty}");
        let listed = get_object_query(
            &cell.reads(),
            &scope,
            actor,
            ty,
            &ObjectQueryParams::default(),
            &Mapping,
        );
        match expected {
            None => assert!(listed.is_err()),
            Some(t) if !t.approximate => assert_eq!(listed.unwrap().total, Some(t)),
            Some(_) => assert_eq!(listed.unwrap().total.map(|t| t.count), Some(visible[ty])),
        }
    }
    assert!(counts.keys().all(|name| name == TYPE || name == OTHER));
}

#[test]
fn lineage_requires_sources_and_compares_proven_neighbors() {
    use norn_api::object_routes::lineage::get_object_lineage;
    let scope = query_scope(Some("org_demo"), Some("dev"));
    for (sources, revisions) in [(false, 1), (true, 1), (true, 32)] {
        let mut grants = Grants::default();
        grants.collections.insert(TYPE.into());
        grants.population.insert("sample".into());
        grants.values.insert("sample".into());
        if sources {
            grants.sources.insert("sample".into());
        }
        let cell = revision_host(&[(TYPE, "sample".into())], grants, revisions);
        let read =
            |key| get_object_lineage(&cell.reads(), &scope, Some(CALLER), TYPE, key, &Mapping);
        if !sources {
            assert_eq!(
                read("sample").err().unwrap().code,
                read("missing").err().unwrap().code
            );
            continue;
        }
        let doc = serde_json::to_value(read("sample").unwrap()).unwrap();
        assert!(!doc.to_string().contains("silver"));
        let versions = doc["versions"].as_array().unwrap();
        assert_eq!(versions[0]["version"], revisions + 1);
        assert_eq!(doc["truncated"], revisions == 32);
        if revisions == 1 {
            assert_eq!(versions[0]["changedProperties"], json!(["metal"]));
            assert!(
                versions[1]["changedProperties"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("occurred_at"))
            );
        } else {
            assert_eq!(versions.len(), 32);
            assert_eq!(versions[0]["changedProperties"], json!([]));
            assert_eq!(versions[31]["changedProperties"], json!(["metal"]));
        }
    }
}
