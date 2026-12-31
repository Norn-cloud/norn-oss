#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration assertions over admitted worlds"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{
    EntityArtifactSetContext, ObservationIngress, ReceiptSources, ViewIfcTier, ViewPlanError,
    admit_view_plan, admit_world,
};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::label::{ConfidentialOutcome, ConfidentialOutcomeParse, IntegrityLevel, LabelSet};
use norn_ir::v2::view::{SortDirection, ViewIrV2};
use norn_ir::{
    ArtifactEnvelope, EffectiveMarkingMode, MarkingId, MaskPolicy, ResourceLimitProfile,
};
use serde_json::{Value, json};

use crate::checker_fixture::envelope;

fn seventy_marking_artifacts() -> Vec<ArtifactEnvelope> {
    let mut markings = Vec::with_capacity(70);
    let mut ids = Vec::with_capacity(70);
    for idx in 0..70_u32 {
        let id = format!("pii.field_{idx:02}");
        ids.push(id.clone());
        markings.push(json!({
            "id": id,
            "label": format!("Field {idx:02}"),
            "severity": "moderate",
            "category": "pii.contact",
            "mask": { "kind": "redacted" }
        }));
    }
    let catalog = envelope(
        "demo.markings.entity",
        "entity",
        &json!({
            "entityVersion": "2.0",
            "markings": markings
        }),
    );
    let vault = envelope(
        "demo.Vault.entity",
        "entity",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Vault",
                "properties": [
                    { "id": "code", "type": { "kind": "text" } },
                    { "id": "secret", "type": { "kind": "text" }, "markings": ids }
                ]
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "views": [
                        {
                            "viewId": "demo.vault_codes",
                            "from": "demo.Vault",
                            "select": [
                                {
                                    "name": "code",
                                    "ty": { "kind": "text", "maxBytes": 32 },
                                    "value": { "kind": "field", "path": { "property": "code" } }
                                }
                            ],
                            "orderBy": [{ "column": "code", "direction": "asc" }],
                            "defaultLimit": 10,
                            "maxLimit": 50
                        }
                    ]
                }
            }
        }),
    );
    let policy = envelope(
        "demo.access.policy",
        "policy",
        &json!({
            "accessVersion": "0.1",
            "policyId": "demo.access",
            "principalCatalog": [
                { "name": "auditor", "type": "bool", "source": { "kind": "role" } },
                { "name": "operator", "type": "bool", "source": { "kind": "role" } }
            ],
            "rules": [
                {
                    "ruleId": "read_vault",
                    "actions": ["norn.read"],
                    "resourceType": "demo.Vault",
                    "scope": { "dimensions": ["org"] },
                    "allOf": [{ "role": { "anyOf": ["auditor", "operator"] } }]
                }
            ]
        }),
    );
    vec![catalog, vault, policy]
}

#[test]
fn admitted_world_preserves_unbounded_markings_and_key_mode_sensitivity() {
    let artifacts = seventy_marking_artifacts();
    let sources = ReceiptSources::from_decoded(artifacts, Vec::new(), BTreeMap::new())
        .expect("decode receipt sources");
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();

    let world_full = admit_world(
        &sources,
        &context,
        &limits,
        None,
        EffectiveMarkingMode::Full,
    )
    .expect("admit full world");
    let world_saved = admit_world(
        &sources,
        &context,
        &limits,
        None,
        EffectiveMarkingMode::AsSaved,
    )
    .expect("admit saved world");

    assert_eq!(world_full.markings().len(), 70);
    assert_eq!(world_saved.markings().len(), 70);
    assert_ne!(world_full.key(), world_saved.key());
    assert_eq!(
        world_full.effective_marking_mode(),
        EffectiveMarkingMode::Full
    );
    assert_eq!(
        world_saved.effective_marking_mode(),
        EffectiveMarkingMode::AsSaved
    );

    let vault_markings = world_full
        .effective_type_markings()
        .get("demo.Vault")
        .expect("demo.Vault effective markings");
    assert_eq!(
        vault_markings
            .markings_for_property(&PropertyId("secret".to_owned()))
            .len(),
        70
    );
    assert!(
        vault_markings
            .markings_for_property(&PropertyId("code".to_owned()))
            .is_empty()
    );
    assert_eq!(world_full.capabilities(), &["norn.read".to_owned()]);
    assert_eq!(
        world_full.roles(),
        &["auditor".to_owned(), "operator".to_owned()]
    );

    let plan = world_full
        .view("demo.vault_codes")
        .expect("admitted demo.vault_codes plan");
    assert_eq!(plan.order_keys(), &[(0_usize, SortDirection::Asc)]);
    assert!(!plan.is_grouped());
    assert!(world_full.withheld_views().is_empty());
    assert_eq!(
        world_full.view_ifc_tier("demo.vault_codes"),
        Some(ViewIfcTier::Unmarked)
    );
    assert_eq!(
        world_full.observation_ingress("demo.Vault"),
        ObservationIngress::CommandOnly
    );

    for world in [&world_full, &world_saved] {
        for (name, obj) in world.effective_objects() {
            let entry = world
                .effective_type_markings()
                .get(name)
                .expect("effective markings entry");
            let mut expected_obj = obj.markings.clone();
            expected_obj.sort();
            expected_obj.dedup();
            assert_eq!(entry.object_markings(), expected_obj.as_slice());
            for prop in &obj.properties {
                let mut expected_prop = prop.markings.clone();
                expected_prop.sort();
                expected_prop.dedup();
                assert_eq!(
                    entry.markings_for_property(&prop.id),
                    expected_prop.as_slice()
                );
            }
        }
    }
}

#[test]
fn admitted_world_propagates_whole_object_markings_to_every_property_in_both_modes() {
    let catalog = envelope(
        "demo.markings.entity",
        "entity",
        &json!({
            "entityVersion": "2.0",
            "markings": [{
                "id": "pii.record",
                "label": "Record",
                "severity": "high",
                "category": "pii.contact",
                "mask": { "kind": "null" }
            }]
        }),
    );
    let record = envelope(
        "demo.Sealed.entity",
        "entity",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Sealed",
                "markings": ["pii.record"],
                "properties": [
                    { "id": "note", "type": { "kind": "text" } }
                ]
            }
        }),
    );
    let sources = ReceiptSources::from_decoded(vec![catalog, record], Vec::new(), BTreeMap::new())
        .expect("decode sources");
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();
    for mode in [EffectiveMarkingMode::Full, EffectiveMarkingMode::AsSaved] {
        let world = admit_world(&sources, &context, &limits, None, mode).expect("admit world");
        let entry = world
            .effective_type_markings()
            .get("demo.Sealed")
            .expect("demo.Sealed markings");
        let expected = [MarkingId("pii.record".to_owned())];
        assert_eq!(entry.object_markings(), &expected);
        assert_eq!(
            entry.markings_for_property(&PropertyId("note".to_owned())),
            &expected
        );
    }
}

#[test]
fn admit_view_plan_rejects_unknown_order_column_ungrouped_reads_and_hops() {
    let valid: ViewIrV2 = serde_json::from_value(json!({
        "viewId": "demo.ok",
        "from": "demo.Item",
        "groupBy": ["team"],
        "select": [
            { "name": "team", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "team" } } },
            { "name": "total", "ty": { "kind": "int", "lo": 0, "hi": 1000 }, "value": { "kind": "aggregate", "fun": "count" } }
        ],
        "orderBy": [{ "column": "total", "direction": "desc" }],
        "defaultLimit": 10,
        "maxLimit": 50
    }))
    .expect("valid view");
    let plan = admit_view_plan(&valid).expect("admit valid grouped view");
    assert!(plan.is_grouped());
    assert_eq!(plan.order_keys(), &[(1_usize, SortDirection::Desc)]);

    let bad_order: ViewIrV2 = serde_json::from_value(json!({
        "viewId": "demo.bad_order",
        "from": "demo.Item",
        "select": [
            { "name": "team", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "team" } } }
        ],
        "orderBy": [{ "column": "missing_col", "direction": "asc" }],
        "defaultLimit": 10,
        "maxLimit": 50
    }))
    .expect("bad order view");
    assert_eq!(
        admit_view_plan(&bad_order),
        Err(ViewPlanError::UnknownOrderColumn {
            column: "missing_col".to_owned()
        })
    );

    let bad_group: ViewIrV2 = serde_json::from_value(json!({
        "viewId": "demo.bad_group",
        "from": "demo.Item",
        "groupBy": ["team"],
        "select": [
            { "name": "team", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "team" } } },
            { "name": "owner", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "owner" } } },
            { "name": "n", "ty": { "kind": "int", "lo": 0, "hi": 1000 }, "value": { "kind": "aggregate", "fun": "count" } }
        ],
        "defaultLimit": 10,
        "maxLimit": 50
    }))
    .expect("bad grouped view");
    assert_eq!(
        admit_view_plan(&bad_group),
        Err(ViewPlanError::UngroupedColumn {
            column: "owner".to_owned()
        })
    );

    let hopped: ViewIrV2 = serde_json::from_value(json!({
        "viewId": "demo.hopped",
        "from": "demo.Charge",
        "select": [
            { "name": "code", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "hops": ["line"], "property": "currency" } } }
        ],
        "defaultLimit": 10,
        "maxLimit": 50
    }))
    .expect("hopped view");
    assert!(matches!(
        admit_view_plan(&hopped),
        Err(ViewPlanError::HopUnsupported(_))
    ));
}

#[test]
fn confidential_outcome_and_mask_policy_enforce_lattice_contracts() {
    assert_eq!(
        ConfidentialOutcome::parse_serde_value(None),
        ConfidentialOutcomeParse::Absent
    );
    assert_eq!(
        ConfidentialOutcome::parse_serde_value(Some(&Value::Null)),
        ConfidentialOutcomeParse::Absent
    );
    assert!(matches!(
        ConfidentialOutcome::parse_serde_value(Some(&json!([]))),
        ConfidentialOutcomeParse::Invalid(_)
    ));
    assert!(matches!(
        ConfidentialOutcome::parse_serde_value(Some(&json!([""]))),
        ConfidentialOutcomeParse::Invalid(_)
    ));
    assert!(matches!(
        ConfidentialOutcome::parse_serde_value(Some(&json!(["  "]))),
        ConfidentialOutcomeParse::Invalid(_)
    ));
    assert!(serde_json::from_value::<ConfidentialOutcome>(json!([])).is_err());

    let parsed = ConfidentialOutcome::parse_serde_value(Some(&json!(["pii.contact"])));
    assert!(
        matches!(
            parsed,
            ConfidentialOutcomeParse::Valid(ref outcome)
                if outcome.markings() == [MarkingId("pii.contact".to_owned())]
        ),
        "expected valid confidential outcome, got {parsed:?}"
    );

    assert!(MaskPolicy::Null {}.weakened_by(&MaskPolicy::Redacted {}));
    assert!(!MaskPolicy::Redacted {}.weakened_by(&MaskPolicy::Null {}));
    assert_eq!(
        MaskPolicy::strongest(&MaskPolicy::Redacted {}, &MaskPolicy::Null {}),
        &MaskPolicy::Null {}
    );
    assert_eq!(
        MaskPolicy::strongest(&MaskPolicy::Null {}, &MaskPolicy::Redacted {}),
        &MaskPolicy::Null {}
    );
    assert_eq!(
        LabelSet::bottom_trusted().integrity,
        IntegrityLevel::Trusted
    );
    assert_eq!(
        LabelSet::public_untrusted().integrity,
        IntegrityLevel::Untrusted
    );
}
