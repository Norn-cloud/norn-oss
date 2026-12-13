//! Correspondence to verification/definition-catalog-v1/SPEC.md.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "catalog assertions"
)]

use crate::{
    checker_fixture::{assert_code, check_set},
    ir_fixture as ir,
};
use norn_checker::definition_catalog::project;
use norn_checker::{EntityArtifactSetContext, check_artifact_set, resolve_artifact_set};
use norn_ir::definition_catalog::{DefinitionCatalog, LawBinding, Member, MemberRef};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const ORDER: &str = "ir/legacy-core/commerce.SalesOrder.entity.json";

const INVOICE: &str = "ir/commerce-sales-order-submit-invoice.action.json";

fn read_json(path: &str) -> Value {
    crate::core_preservation_fixtures::read_json(
        &crate::core_preservation_fixtures::repo_root()
            .join("fixtures")
            .join(path),
    )
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).expect("envelope decodes")
}

fn catalog(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> DefinitionCatalog {
    resolve_artifact_set(artifacts, base).expect("set resolves");
    project(artifacts, base, &BTreeSet::new()).expect("catalog projects")
}

fn sales_order() -> ArtifactEnvelope {
    envelope(read_json(ORDER))
}

fn submit_invoice() -> ArtifactEnvelope {
    envelope(read_json(INVOICE))
}

fn pin(at: &MemberRef) -> String {
    format!("{}@{} {}", at.artifact_id, at.version, at.member.id())
}

fn writes(catalog: &DefinitionCatalog) -> String {
    let mut rows: Vec<_> = catalog
        .writes
        .iter()
        .map(|row| {
            assert!(catalog.contains(&row.target), "{row:?}");
            format!(
                "{} {:?} {}",
                row.writer.artifact_id,
                row.via,
                pin(&row.target)
            )
        })
        .collect();
    rows.sort();
    rows.join("\n")
}

fn law_fixtures(name: &str) -> Vec<Value> {
    serde_json::from_value(read_json(&format!("law-ir/{name}.json"))).expect("artifact list")
}

#[test]
fn laws_bind_their_subject_and_response() {
    let artifacts: Vec<_> = law_fixtures("entities")
        .into_iter()
        .chain(law_fixtures("laws"))
        .map(envelope)
        .collect();
    let projected = catalog(&artifacts, &[]);
    assert_eq!(projected.laws.len(), 5);
    for row in &projected.laws {
        if row.at.artifact_id == "erpnext.invariant_identity.law" {
            assert!(projected.contains(&row.subject));
            assert_eq!(
                pin(&row.subject),
                "erpnext.PurchaseOrder.entity@0.1.0 type:erpnext.PurchaseOrder"
            );
            assert_eq!(
                row.binds,
                Some(LawBinding::Invariant {
                    owner: row.subject.clone(),
                    invariant: "amount_frozen".into()
                })
            );
        } else {
            assert!(row.binds.is_none(), "{row:?}");
        }
    }
    assert!(
        projected
            .laws
            .iter()
            .any(|row| row.at.artifact_id == "erpnext.invariant_identity.law")
    );
}

#[test]
fn the_projection_is_deterministic_and_order_independent() {
    let forward = catalog(&[sales_order(), submit_invoice()], &[]);
    let reverse = catalog(&[submit_invoice(), sales_order()], &[]);
    assert_eq!(forward, reverse);
    let bytes = serde_json::to_string(&forward).expect("catalog serializes");
    assert!(bytes.starts_with(r#"{"format":"norn.catalog/1","#));
    let round_trip: DefinitionCatalog = serde_json::from_str(&bytes).expect("catalog decodes");
    assert_eq!(round_trip, forward);
}

fn entity(id: &str, payload: &Value) -> ArtifactEnvelope {
    let namespace = if id.starts_with("test.") {
        "test"
    } else {
        "shop"
    };
    envelope(ir::Envelope::draft(id, "entity", namespace, id, "1.0.0").payload(payload.clone()))
}

fn assert_facets(catalog: &DefinitionCatalog) {
    assert!(
        catalog
            .facets
            .iter()
            .all(|row| catalog.contains(&row.concept) && catalog.contains(&row.member))
    );
}

fn case_artifact(entry: &Value) -> ArtifactEnvelope {
    let mut value = read_json(
        entry
            .as_str()
            .or_else(|| entry["fixture"].as_str())
            .expect("fixture path"),
    );
    for (key, member) in entry
        .get("patch")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        value[key] = member.clone();
    }
    envelope(value)
}

fn admitted_write_types(writer: &ArtifactEnvelope) -> BTreeSet<String> {
    let payload = json!(writer.payload.to_json_value());
    if payload.get("effectProgram").is_some() {
        payload["writes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["entityKind"].as_str().map(str::to_owned))
            .collect()
    } else {
        payload
            .pointer("/outputSchema/properties/facts/items/properties/objectType/enum")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row.as_str().map(str::to_owned))
            .collect()
    }
}

#[test]
fn over_every_admitted_fixture_set_the_catalog_writes_what_admission_admits() {
    let dir = crate::core_preservation_fixtures::repo_root().join("fixtures/ir/artifact-set");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("cases")
        .map(|entry| entry.expect("case").path())
        .filter(|path| path.to_string_lossy().ends_with(".case.json"))
        .collect();
    paths.sort();
    let mut checked = 0usize;
    for path in paths {
        let case = crate::core_preservation_fixtures::read_json(&path);
        if case["expect"]
            .as_array()
            .is_none_or(|rows| !rows.is_empty())
            || case.get("tenant").is_some()
        {
            continue;
        }
        let load = |key| {
            case[key]
                .as_array()
                .into_iter()
                .flatten()
                .map(case_artifact)
                .collect::<Vec<_>>()
        };
        let (artifacts, base) = (load("artifacts"), load("base"));
        let registry = case["registry"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|name| PropertyTypeName(name.as_str().expect("registry name").into()))
            .collect();
        let context = EntityArtifactSetContext {
            base: &base,
            registry: &registry,
            tenant: None,
        };
        assert_eq!(check_artifact_set(&artifacts, &context), [], "{path:?}");
        let projected = project(&artifacts, &base, &registry).expect("catalog");
        for writer in artifacts.iter().chain(&base).filter(|writer| {
            matches!(
                writer.kind(),
                norn_ir::ArtifactKind::Action | norn_ir::ArtifactKind::Rule
            )
        }) {
            let written: BTreeSet<_> = projected
                .writes
                .iter()
                .filter(|row| row.writer.artifact_id == writer.artifact_id)
                .filter_map(|row| match &row.target.member {
                    Member::Type { type_name }
                    | Member::Property { type_name, .. }
                    | Member::Transition { type_name, .. } => Some(type_name.clone()),
                    Member::Artifact { .. }
                    | Member::Link { .. }
                    | Member::State { .. }
                    | Member::ObjectMap { .. }
                    | Member::Law { .. } => None,
                })
                .collect();
            let admitted = admitted_write_types(writer);
            assert_eq!(written, admitted, "{path:?}: {}", writer.artifact_id);
            checked = checked.saturating_add(usize::from(!admitted.is_empty()));
        }
        assert!(
            projected
                .writes
                .iter()
                .all(|row| projected.contains(&row.target)),
            "{path:?}"
        );
    }
    assert!(checked >= 3, "admitted writers: {checked}");
}

fn assert_projection_write_refused(template: &Value, payload: Value) {
    let mut forged = template.clone();
    forged["payload"] = payload;
    assert_code(
        &norn_checker::check_artifact_json(&forged),
        "core.graph.catalog_write",
    );
}

#[test]
fn graph_catalog_retains_semantics_and_refuses_projection_writes() {
    let mut wire = law_fixtures("entities").remove(0);
    let corpus: Value = serde_json::from_str(include_str!("fixtures/lifecycle-typed-guards.json"))
        .expect("guard corpus");
    wire["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] =
        json!([corpus["guards"]["always-true"]]);
    let law = law_fixtures("laws").remove(0);
    let artifacts = [envelope(wire.clone()), envelope(law)];
    assert_eq!(check_set(&artifacts, &[]), []);
    let retained = catalog(&[], &artifacts);
    for artifact in &artifacts {
        let row = retained
            .artifact(&artifact.artifact_id, &artifact.version)
            .expect("exact pin");
        assert!(!row.candidate);
        assert_eq!(
            row.sha256,
            norn_checker::receipt::ArtifactRef::of(artifact)
                .expect("hash")
                .sha256
        );
    }
    let law = &retained.laws[0];
    assert_eq!(
        law.at.member,
        Member::Law {
            law: "erpnext.no_unpaid_ship".into()
        }
    );
    let transition = &retained.transitions[0];
    let source = &wire["payload"]["objectType"]["lifecycles"][0]["transitions"][0];
    assert_eq!(json!(transition.from), source["from"]);
    assert_eq!(transition.to, source["to"].as_str().expect("state"));
    assert_eq!(json!(transition.guards), source["guards"]);
    assert_facets(&retained);
    for payload in [json!(law), json!(transition), json!(retained)] {
        assert_projection_write_refused(&wire, payload);
    }
    assert_eq!(catalog(&[], &artifacts), retained);
}
