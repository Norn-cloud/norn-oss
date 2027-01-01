use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{
    EntityArtifactSetContext, ObservationIngress, ReceiptSources, ViewIfcTier, ViewPlanError,
    WithheldView, admit_view_plan, admit_world,
};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::label::{ConfidentialOutcome, ConfidentialOutcomeParse, IntegrityLevel, LabelSet};
use norn_ir::v2::view::{SortDirection, ViewIrV2};
use norn_ir::{
    ArtifactEnvelope, EffectiveMarkingMode, MarkingId, MaskPolicy, ResourceLimitProfile,
};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

use crate::checker_fixture::{envelope, hegel, ints};

#[track_caller]
fn must_ok<T, E: std::fmt::Debug>(res: Result<T, E>, label: &str) -> Option<T> {
    let err = res.as_ref().err();
    assert!(err.is_none(), "{label}: {err:?}");
    res.ok()
}

#[track_caller]
fn must_some<T>(opt: Option<T>, label: &str) -> Option<T> {
    assert!(opt.is_some(), "missing {label}");
    opt
}

fn unbounded_marking_artifacts(count: usize) -> Vec<ArtifactEnvelope> {
    let mut markings = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    for idx in 0..count {
        let id = format!("pii.field_{idx:03}");
        ids.push(id.clone());
        markings.push(json!({
            "id": id,
            "label": format!("Field {idx:03}"),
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
    hegel(4, |tc| {
        let count = tc.draw(ints(65_usize, 76_usize));
        let artifacts = unbounded_marking_artifacts(count);
        let Some(sources) = must_ok(
            ReceiptSources::from_decoded(artifacts, Vec::new(), BTreeMap::new()),
            "decode receipt sources",
        ) else {
            return;
        };
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        let limits = ResourceLimitProfile::norn_limits_v1();

        let Some(world_full) = must_ok(
            admit_world(
                &sources,
                &context,
                &limits,
                None,
                EffectiveMarkingMode::Full,
            ),
            "admit full world",
        ) else {
            return;
        };
        let Some(world_saved) = must_ok(
            admit_world(
                &sources,
                &context,
                &limits,
                None,
                EffectiveMarkingMode::AsSaved,
            ),
            "admit saved world",
        ) else {
            return;
        };

        assert_eq!(world_full.markings().len(), count);
        assert_eq!(world_saved.markings().len(), count);
        assert_ne!(world_full.key(), world_saved.key());
        assert_eq!(
            world_full.effective_marking_mode(),
            EffectiveMarkingMode::Full
        );
        assert_eq!(
            world_saved.effective_marking_mode(),
            EffectiveMarkingMode::AsSaved
        );

        let Some(vault_markings) = must_some(
            world_full.effective_type_markings().get("demo.Vault"),
            "demo.Vault effective markings",
        ) else {
            return;
        };
        assert_eq!(
            vault_markings
                .markings_for_property(&PropertyId("secret".to_owned()))
                .len(),
            count
        );
        let no_markings: &[MarkingId] = &[];
        assert_eq!(
            vault_markings.markings_for_property(&PropertyId("code".to_owned())),
            no_markings
        );
        assert_eq!(world_full.capabilities(), &["norn.read".to_owned()]);
        assert_eq!(
            world_full.roles(),
            &["auditor".to_owned(), "operator".to_owned()]
        );

        let Some(plan) = must_some(world_full.view("demo.vault_codes"), "demo.vault_codes plan")
        else {
            return;
        };
        assert_eq!(plan.order_keys(), &[(0_usize, SortDirection::Asc)]);
        assert!(!plan.is_grouped());
        let no_withheld: &[WithheldView] = &[];
        assert_eq!(world_full.withheld_views(), no_withheld);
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
                let Some(entry) = must_some(world.effective_type_markings().get(name), name) else {
                    return;
                };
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
    });
}

#[test]
fn admitted_world_propagates_whole_object_markings_to_every_property_in_both_modes() {
    hegel(4, |tc| {
        let suffix = tc.draw(ints(1_u32, 99_u32));
        let marking = format!("pii.record_{suffix}");
        let catalog = envelope(
            "demo.markings.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "markings": [{
                    "id": marking,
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
                    "markings": [marking],
                    "properties": [
                        { "id": "note", "type": { "kind": "text" } }
                    ]
                }
            }),
        );
        let iface = envelope(
            "demo.Tagged.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "interface": {
                    "name": "demo.Tagged",
                    "properties": [
                        { "id": "tag", "type": { "kind": "text" }, "markings": [marking] }
                    ]
                }
            }),
        );
        let impl_obj = envelope(
            "demo.Plain.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "demo.Plain",
                    "implements": ["demo.Tagged"],
                    "properties": [
                        { "id": "tag", "type": { "kind": "text" } }
                    ]
                }
            }),
        );
        let Some(sources) = must_ok(
            ReceiptSources::from_decoded(
                vec![catalog, record, iface, impl_obj],
                Vec::new(),
                BTreeMap::new(),
            ),
            "decode sources",
        ) else {
            return;
        };
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        let limits = ResourceLimitProfile::norn_limits_v1();
        for mode in [EffectiveMarkingMode::Full, EffectiveMarkingMode::AsSaved] {
            let Some(world) = must_ok(
                admit_world(&sources, &context, &limits, None, mode),
                "admit world",
            ) else {
                return;
            };
            let Some(entry) = must_some(
                world.effective_type_markings().get("demo.Sealed"),
                "demo.Sealed markings",
            ) else {
                return;
            };
            let expected = [MarkingId(marking.clone())];
            assert_eq!(entry.object_markings(), &expected);
            assert_eq!(
                entry.markings_for_property(&PropertyId("note".to_owned())),
                &expected
            );
            let Some(plain_eff) = must_some(
                world.effective_objects().get("demo.Plain"),
                "demo.Plain object",
            ) else {
                return;
            };
            let Some(plain_markings) = must_some(
                world.effective_type_markings().get("demo.Plain"),
                "demo.Plain markings",
            ) else {
                return;
            };
            let mut expected_tag = plain_eff
                .properties
                .iter()
                .find(|prop| prop.id.as_str() == "tag")
                .map_or_else(Vec::new, |prop| prop.markings.clone());
            expected_tag.sort();
            expected_tag.dedup();
            assert_eq!(
                plain_markings.markings_for_property(&PropertyId("tag".to_owned())),
                expected_tag.as_slice()
            );
        }
    });
}

#[test]
fn admit_view_plan_rejects_unknown_order_column_ungrouped_reads_and_hops() {
    hegel(16, |tc| {
        let missing = format!("missing_{}", tc.draw(ints(1_u32, 999_u32)));
        let ungrouped = format!("owner_{}", tc.draw(ints(1_u32, 999_u32)));
        let Some(valid) = must_ok(
            serde_json::from_value::<ViewIrV2>(json!({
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
            })),
            "decode valid view",
        ) else {
            return;
        };
        let Some(plan) = must_ok(admit_view_plan(&valid), "admit valid grouped view") else {
            return;
        };
        assert!(plan.is_grouped());
        assert_eq!(plan.order_keys(), &[(1_usize, SortDirection::Desc)]);

        let Some(bad_order) = must_ok(
            serde_json::from_value::<ViewIrV2>(json!({
                "viewId": "demo.bad_order",
                "from": "demo.Item",
                "select": [
                    { "name": "team", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "team" } } }
                ],
                "orderBy": [{ "column": missing, "direction": "asc" }],
                "defaultLimit": 10,
                "maxLimit": 50
            })),
            "decode bad order view",
        ) else {
            return;
        };
        assert_eq!(
            admit_view_plan(&bad_order),
            Err(ViewPlanError::UnknownOrderColumn { column: missing })
        );

        let Some(bad_group) = must_ok(
            serde_json::from_value::<ViewIrV2>(json!({
                "viewId": "demo.bad_group",
                "from": "demo.Item",
                "groupBy": ["team"],
                "select": [
                    { "name": "team", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": "team" } } },
                    { "name": ungrouped, "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "property": ungrouped } } },
                    { "name": "n", "ty": { "kind": "int", "lo": 0, "hi": 1000 }, "value": { "kind": "aggregate", "fun": "count" } }
                ],
                "defaultLimit": 10,
                "maxLimit": 50
            })),
            "decode bad grouped view",
        ) else {
            return;
        };
        assert_eq!(
            admit_view_plan(&bad_group),
            Err(ViewPlanError::UngroupedColumn { column: ungrouped })
        );

        let Some(hopped) = must_ok(
            serde_json::from_value::<ViewIrV2>(json!({
                "viewId": "demo.hopped",
                "from": "demo.Charge",
                "select": [
                    { "name": "code", "ty": { "kind": "text", "maxBytes": 32 }, "value": { "kind": "field", "path": { "hops": ["line"], "property": "currency" } } }
                ],
                "defaultLimit": 10,
                "maxLimit": 50
            })),
            "decode hopped view",
        ) else {
            return;
        };
        assert!(matches!(
            admit_view_plan(&hopped),
            Err(ViewPlanError::HopUnsupported(_))
        ));
    });
}

#[test]
fn confidential_outcome_and_mask_policy_enforce_lattice_contracts() {
    hegel(32, |tc| {
        let a_n = tc.draw(ints(1_u32, 32_u32));
        let b_n = tc.draw(ints(1_u32, 32_u32));
        let id = format!("pii.m_{}", tc.draw(gs::from_regex("[a-z]{1,8}")));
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

        let parsed = ConfidentialOutcome::parse_serde_value(Some(&json!([&id])));
        let expected = [MarkingId(id)];
        assert!(
            matches!(
                parsed,
                ConfidentialOutcomeParse::Valid(ref outcome)
                    if outcome.markings() == expected
            ),
            "expected valid confidential outcome, got {parsed:?}"
        );

        assert!(MaskPolicy::Null {}.weakened_by(&MaskPolicy::Redacted {}));
        assert!(!MaskPolicy::Redacted {}.weakened_by(&MaskPolicy::Null {}));
        assert_eq!(
            MaskPolicy::LastN { count: a_n }.weakened_by(&MaskPolicy::LastN { count: b_n }),
            b_n > a_n
        );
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
    });
}
