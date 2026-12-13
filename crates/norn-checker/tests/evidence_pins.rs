#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "evidence identity scenarios"
)]
use norn_checker::obligations::evidence::{
    EvidenceError, EvidenceIdentity, EvidencePins, EvidenceTool,
};
use norn_checker::obligations::{ApprovedContract, Challenge, DefinitionSource};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
fn pool() -> Vec<Value> {
    let mut artifacts: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/entities.json"))
            .expect("generated entities");
    artifacts.extend(
        serde_json::from_str::<Vec<Value>>(include_str!("../../../fixtures/law-ir/laws.json"))
            .expect("generated LawIR"),
    );
    let property = norn_ir::PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::default(),
        scale: norn_ir::WholeNumber(3),
        rounding: None,
        unit: Some(norn_ir::UnitRef {
            system: norn_ir::UnitSystem::Ucum,
            code: "g".into(),
        }),
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    };
    let mut mass = artifacts[0]["payload"]["objectType"]["properties"][1].clone();
    mass["id"] = json!("mass");
    mass["type"] = serde_json::to_value(property).expect("Rust-authored quantity type");
    artifacts[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(mass);
    let pin = norn_ir::ArtifactDependency {
        artifact_id: "core.units".into(),
        kind: norn_ir::ArtifactKind::Entity,
        version: Some("1.0.0".into()),
        required: true,
    };
    artifacts[0]["dependencies"] = serde_json::to_value(vec![pin]).expect("unit dependency");
    artifacts.push(
        serde_json::from_str(include_str!(
            "../../../registry/core/artifacts/core.units.json"
        ))
        .expect("retained unit catalog"),
    );
    artifacts
}
fn challenge(artifacts: &[Value]) -> Challenge {
    let typed: Vec<norn_ir::ArtifactEnvelope> = artifacts
        .iter()
        .map(|a| serde_json::from_value(a.clone()).expect("typed artifact"))
        .collect();
    let findings = crate::checker_fixture::check_set(&typed, &[]);
    assert_eq!(findings, [], "fixture admission: {findings:?}");
    let source = DefinitionSource::parse(
        &serde_json::to_string(artifacts).expect("exact source"),
        "[]",
    )
    .expect("parse admitted source");
    let registry = BTreeSet::new();
    ApprovedContract::approve(
        &source,
        &registry,
        json!({"expression":"norn-zen/6","units":"pinned"}),
        json!({"host":"single-cell"}),
        json!({"required":"bounded","checker":"unknown"}),
    )
    .expect("admission")
    .challenge(&source, &registry)
    .expect("checker-generated goals")
}
fn tool() -> EvidenceTool {
    EvidenceTool {
        id: "test.identity-only".into(),
        version: "1".into(),
        implementation_sha256: "a".repeat(64),
    }
}
fn pins(challenge: &Challenge, seed: u64) -> EvidencePins {
    challenge
        .evidence_pins(0, tool(), r#"{"steps":8,"fairness":[]}"#, seed)
        .expect("generated goal identity")
}
fn mapping_pool() -> Vec<Value> {
    let mut pool = pool();
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/synthetic-contact.source_schema.json"
    ))
    .expect("checked-in source schema");
    source["artifactId"] = json!("toy.schema");
    source["payload"]["fields"][0]["name"] = json!("id");
    let typed: norn_ir::ArtifactEnvelope =
        serde_json::from_value(source.clone()).expect("typed schema");
    let digest = norn_checker::ArtifactRef::of(&typed)
        .expect("actual source digest")
        .sha256;
    let id_prop = json!({ "id": "id", "type": { "kind": "text" } });
    let scope = json!({ "orgId": "org_demo", "environmentId": "dev" });
    let prov = json!({ "source": "authoring_sdk", "sourcePath": "tools/norn-ts/fixtures/core/mapping.source.ts" });
    let identified = json!({
        "irVersion": "0.1", "artifactId": "toy.Identified.interface", "kind": "entity",
        "namespace": "toy", "name": "Identified", "version": "1.0.0", "lifecycle": "draft",
        "scope": scope, "dependencies": [], "provenance": prov,
        "payload": { "entityVersion": "2.0", "interface": { "name": "toy.Identified", "properties": [id_prop] } }
    });
    let row = json!({
        "irVersion": "0.1", "artifactId": "toy.Row.entity", "kind": "entity",
        "namespace": "toy", "name": "Row", "version": "1.0.0", "lifecycle": "draft",
        "scope": scope, "provenance": prov,
        "dependencies": [{ "artifactId": "toy.Identified.interface", "kind": "entity", "version": "1.0.0", "required": true }],
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "toy.Row", "properties": [id_prop], "implements": ["toy.Identified"],
                "identity": [{ "name": "primary", "properties": ["id"] }]
            }
        }
    });
    let mut mapping: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/synthetic-rows.mapping.json"
    ))
    .expect("checked-in mapping");
    mapping["payload"]["source"]["sha256"] = json!(digest);
    mapping["payload"]["maps"][0]["properties"] =
        serde_json::to_value(vec![norn_ir::mapping::PropertyMap {
            property: norn_ir::PropertyId("id".into()),
            value: norn_ir::v2::core::CoreProgram {
                params: norn_ir::v2::idx::IdxVec::new(),
                tables: norn_ir::v2::idx::IdxVec::new(),
                body: norn_ir::v2::core::Block {
                    lets: vec![norn_ir::v2::core::Let {
                        id: <norn_ir::v2::idx::ValueId as norn_ir::v2::idx::Idx>::from_raw(0),
                        ty: norn_ir::v2::ty::CoreType::Text { max_bytes: 256 },
                        op: norn_ir::v2::core::Op::Read {
                            path: norn_ir::v2::core::ReadPath {
                                alias: "input".into(),
                                hops: Vec::new(),
                                property: norn_ir::PropertyId("id".into()),
                            },
                        },
                    }],
                    result: <norn_ir::v2::idx::ValueId as norn_ir::v2::idx::Idx>::from_raw(0),
                },
            },
            nested: None,
        }])
        .expect("Rust-authored property map");
    pool.extend([identified, row, mapping, source]);
    pool
}
#[test]
fn any_pin_or_result_edit_is_unknown() {
    crate::checker_fixture::hegel(16, |tc| {
        let seed = tc.draw(gs::integers::<u64>());
        let challenge = challenge(&pool());
        let current = pins(&challenge, seed);
        let joint = || {
            challenge
                .record_evidence(&current, "null")
                .expect("joint edit")
        };
        for field in 0u8..11 {
            let record = challenge.record_evidence(&current, r#"{"status":"bounded-pass"}"#);
            let mut record = record.expect("identity");
            let digest = record.result_sha256.clone();
            match field {
                0 => record.pins.seed ^= 1,
                1 => record.pins.tool.id.push('x'),
                2 => record.pins.tool.version.push('x'),
                3 => record
                    .pins
                    .tool
                    .implementation_sha256
                    .replace_range(..1, "b"),
                4 => record.pins.bounds_json.push(' '),
                5 => record.pins.goal_index = u32::MAX,
                6 => record.pins.goal_sha256.push('0'),
                7 => record.pins.challenge_sha256.push('0'),
                8 => record.challenge_json.push(' '),
                9 => record.result_sha256.push('0'),
                _ => record = joint(),
            }
            let identity = challenge.evidence_identity(&current, &digest, &record);
            assert_eq!(identity, EvidenceIdentity::Unknown, "field {field}");
            let reused = challenge.record_evidence(&record.pins, "null");
            assert!(
                !(5..=7).contains(&field) || reused.is_err(),
                "field {field}"
            );
        }
    });
}
#[test]
fn writer_unit_and_mapping_edits_stale_both_result_kinds() {
    crate::checker_fixture::hegel(16, |tc| {
        let kind = tc.draw(crate::checker_fixture::ints(0_u8, 2));
        let seed = tc.draw(gs::integers::<u64>());
        let counterexample = tc.draw(gs::booleans());
        let mut pool = mapping_pool();
        let old = challenge(&pool);
        let old_pins = pins(&old, seed);
        let results = [
            r#"{"status":"bounded-pass"}"#,
            r#"{"status":"counterexample"}"#,
        ];
        let record = old.record_evidence(&old_pins, results[usize::from(counterexample)]);
        let record = record.expect("result identity");
        match kind {
            0 => {
                pool[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] =
                    serde_json::from_str(include_str!("../../../fixtures/law-ir/paid-guards.json"))
                        .expect("typed guard");
            }
            1 => {
                pool[0]["payload"]["objectType"]["properties"][2]["type"]["unit"]["code"] =
                    json!("kg");
            }
            _ => {
                pool.iter_mut()
                    .find(|a| a["artifactId"] == "toy.rows")
                    .expect("mapping")["payload"]["maps"][0]["id"] = json!("changed_row");
            }
        }
        let new = challenge(&pool);
        let current = pins(&new, seed);
        assert_ne!(old.sha256(), new.sha256());
        let identity = new.evidence_identity(&current, &record.result_sha256, &record);
        assert_eq!(identity, EvidenceIdentity::Unknown);
        assert_eq!(
            new.record_evidence(&old_pins, "null"),
            Err(EvidenceError::Stale)
        );
    });
}
