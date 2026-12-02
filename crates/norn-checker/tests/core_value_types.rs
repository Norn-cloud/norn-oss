#[path = "../../../registry/core/src/value_types.rs"]
mod value_types;

use std::collections::BTreeSet;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::receipt::{
    ReceiptSources, admission_receipt_sha256, check_artifact_set_with_receipt,
    recover_legacy_admission_receipt, verify_admission_receipt,
};
use norn_checker::{
    ArtifactValidation, EntityArtifactSetContext, EntityContext, EntityModel, check_artifact_set,
    check_entity_model, check_property_type_defs, entity_instance::EffectiveProperty,
};
use norn_expr::env::TypeEnvVersion;
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, ObjectTypeDef, Property, PropertyConstraints, PropertyId,
    PropertyType, PropertyTypeCatalogRootV2, PropertyTypeDef, PropertyTypeName,
    ResourceLimitProfile, RuntimeValue,
};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn extract_catalog(pack: ArtifactEnvelope) -> TestResult<Vec<PropertyTypeDef>> {
    pack.validate()
        .map_err(|err| format!("ordinary entity admission: {err:?}"))?;
    let ArtifactPayload::Entity(payload) = pack.payload else {
        return Err("expected entity catalog".into());
    };
    let root: PropertyTypeCatalogRootV2 = serde_json::from_str(&serde_json::to_string(&payload)?)?;
    Ok(root.property_types)
}

fn combined_catalog() -> TestResult<Vec<PropertyTypeDef>> {
    let mut catalog = extract_catalog(value_types::core_pack()?)?;
    catalog.extend(extract_catalog(value_types::std_pack()?)?);
    Ok(catalog)
}

fn property(name: &str, catalog: &[PropertyTypeDef]) -> EffectiveProperty {
    EffectiveProperty::from_declared_property(
        &Property {
            id: PropertyId("value".to_owned()),
            description: None,
            property_type: PropertyType::Ref {
                name: PropertyTypeName(name.to_owned()),
                additivity: norn_ir::PropertyAdditivity::Undeclared {},
                unit_source: Vec::new(),
            },
            constraints: PropertyConstraints::default(),
            default: None,
            markings: Vec::new(),
            computed: None,
            protected: false,
            origin: None,
            immutable_after_create: false,
        },
        catalog,
    )
}

fn assert_generated_catalog(relative_path: &str, pack: ArtifactEnvelope) -> TestResult {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative_path);
    let exact = RuntimeValue::from_json(serde_json::to_value(&pack)?)
        .map_err(|err| format!("exact runtime value: {err:?}"))?;
    let rendered = format!("{}\n", serde_json::to_string_pretty(&exact)?);
    if std::env::var_os("NORN_CHECKER_UPDATE_GOLDENS").is_some() {
        std::fs::write(&path, &rendered)?;
    }
    assert_eq!(
        std::fs::read_to_string(&path)?,
        rendered,
        "{relative_path} drifted from registry/core/src/value_types.rs"
    );
    let defs = extract_catalog(pack)?;
    assert_eq!(check_property_type_defs(&defs, &BTreeSet::new()), []);
    Ok(())
}

#[test]
fn core_and_std_value_types_match_generated_admitted_catalogs() -> TestResult {
    assert_generated_catalog(
        "../../registry/core/artifacts/core.value_types.entity.json",
        value_types::core_pack()?,
    )?;
    assert_generated_catalog(
        "../../registry/core/artifacts/std.value_types.entity.json",
        value_types::std_pack()?,
    )?;
    Ok(())
}

#[test]
fn iso4217_table_matches_canon_records_and_is_strictly_sorted() -> TestResult {
    assert_eq!(value_types::ISO_4217.len(), 176);
    for pair in value_types::ISO_4217.windows(2) {
        let [prev, next] = pair else {
            return Err("expected 2-element window".into());
        };
        assert!(
            prev < next,
            "ISO_4217 must be strictly sorted and unique: {prev:?} >= {next:?}",
        );
    }
    for code in value_types::ISO_4217 {
        assert_eq!(code.len(), 3, "currency code {code} must be 3 chars");
        assert!(
            code.bytes().all(|b| b.is_ascii_uppercase()),
            "currency code {code} must be ASCII uppercase"
        );
        assert!(
            code != "XTS" && code != "XXX",
            "ISO_4217 must exclude testing/no-currency sentinel {code}"
        );
    }

    let canon_records = include_str!("../../../registry/packs/canon/records.ts");
    let (_, rest) = canon_records
        .split_once("export const ISO_4217 = [")
        .ok_or("ISO_4217 export in registry/packs/canon/records.ts")?;
    let (body, _) = rest
        .split_once("] as const")
        .ok_or("closing `] as const` for ISO_4217")?;
    let canon_codes: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
    assert_eq!(
        canon_codes.as_slice(),
        value_types::ISO_4217.as_slice(),
        "ISO_4217 in registry/core/src/value_types.rs drifted from registry/packs/canon/records.ts"
    );
    Ok(())
}

#[test]
fn materialized_value_types_validate_scalars_and_iso4217_codes() -> TestResult {
    let catalog = combined_catalog()?;

    for (name, value, admitted) in [
        ("iso4217.currency_code", "USD", true),
        ("iso4217.currency_code", "EUR", true),
        ("iso4217.currency_code", "EGP", true),
        ("iso4217.currency_code", "JPY", true),
        ("iso4217.currency_code", "GBP", true),
        ("iso4217.currency_code", "XAU", true),
        ("iso4217.currency_code", "", false),
        ("iso4217.currency_code", "US", false),
        ("iso4217.currency_code", "USDD", false),
        ("iso4217.currency_code", "usd", false),
        ("iso4217.currency_code", "XXX", false),
        ("iso4217.currency_code", "XTS", false),
        ("iso4217.currency_code", "123", false),
        ("ucum.unit_code", "kg", true),
        ("ucum.unit_code", "{each}", true),
        ("ucum.unit_code", "", false),
        ("ucum.unit_code", "k g", false),
        ("iso8601.date", "2026-11-23", true),
        ("iso8601.date", "2026-11-23T00:00:00Z", false),
    ] {
        assert_eq!(
            property(name, &catalog)
                .check_runtime_value(&RuntimeValue::from(value))
                .is_ok(),
            admitted,
            "{name} {value:?}"
        );
    }

    let quantity = property("core.quantity", &catalog);
    let valid_qty = RuntimeValue::from_json(json!(12.345_678))
        .map_err(|err| format!("valid decimal: {err:?}"))?;
    assert!(quantity.check_runtime_value(&valid_qty).is_ok());
    let invalid_qty = RuntimeValue::from_json(json!(12.345_678_9))
        .map_err(|err| format!("invalid decimal: {err:?}"))?;
    assert!(quantity.check_runtime_value(&invalid_qty).is_err());
    Ok(())
}

#[test]
fn core_rea_interfaces_admit_with_materialized_value_types_and_pinned_dependencies() -> TestResult {
    let base = vec![value_types::core_pack()?, value_types::std_pack()?];
    let artifacts: Vec<ArtifactEnvelope> = [
        include_str!("../../../registry/packs/rea/artifacts/core.Agent.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.AgentRole.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Resource.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Commitment.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Hold.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.EconomicEvent.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.LedgerEffect.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Claim.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Conversion.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Exchange.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.HoldableResource.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.ValuedEvent.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.ValuedLedgerEffect.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.ReversibleEvent.interface.json"),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.Hold.measure_matches_resource.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.EconomicEvent.reversal_matches_original.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.ReversibleEvent.no_reversal_of_reversal.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.ReversibleEvent.reversal_flag_requires_link.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.HoldableResource.open_holds_within_quantity.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.ValuedEvent.effects_balance.law.json"
        ),
        include_str!(
            "../../../registry/packs/rea/artifacts/core.ValuedLedgerEffect.currency_matches_event.law.json"
        ),
    ]
    .into_iter()
    .map(serde_json::from_str)
    .collect::<Result<Vec<_>, _>>()?;

    let registry = BTreeSet::new();
    let findings = check_artifact_set(
        &artifacts,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant: None,
        },
    );
    assert_eq!(
        findings,
        [],
        "REA interfaces must admit cleanly over materialized core/std value types"
    );
    Ok(())
}

#[test]
fn single_object_invariants_refuse_opaque_refs_and_cross_object_link_reads() -> TestResult {
    let catalog = combined_catalog()?;
    for (label, object_types, registry, refusal) in [
        (
            "unbodied registry ref",
            json!([{
                "name": "test.UnbodiedInvariant",
                "properties": [
                    { "id": "ext", "type": { "kind": "ref", "name": "external.unbodied_code" } }
                ],
                "invariants": [
                    { "id": "reads_ext", "expression": "self.ext != ''", "message": "must be non-empty" }
                ]
            }]),
            BTreeSet::from([PropertyTypeName("external.unbodied_code".to_owned())]),
            "opaque",
        ),
        (
            "non-scalar json-ext ref",
            json!([{
                "name": "test.NonScalarInvariant",
                "properties": [
                    { "id": "health", "type": { "kind": "ref", "name": "core.health_information" } }
                ],
                "invariants": [
                    { "id": "reads_health", "expression": "self.health != null", "message": "must exist" }
                ]
            }]),
            BTreeSet::new(),
            "opaque",
        ),
        (
            "cross-object link read",
            json!([
                {
                    "name": "test.Owner",
                    "properties": [
                        { "id": "code", "type": { "kind": "ref", "name": "core.code" } }
                    ]
                },
                {
                    "name": "test.Item",
                    "properties": [
                        { "id": "quantity", "type": { "kind": "ref", "name": "core.quantity" } }
                    ],
                    "links": [
                        { "id": "owner", "target": "test.Owner", "cardinality": { "to": "one", "from": "many", "required": true } }
                    ],
                    "invariants": [
                        { "id": "cross_owner", "expression": "self.quantity > 0 and self.owner.code != ''", "message": "cross-object must refuse" }
                    ]
                }
            ]),
            BTreeSet::new(),
            "reads a link or inverse role",
        ),
    ] {
        let object_types: Vec<ObjectTypeDef> = serde_json::from_value(object_types)?;
        let findings = check_entity_model(
            &EntityModel {
                object_types: &object_types,
                ..EntityModel::EMPTY
            },
            &EntityContext {
                catalog: &catalog,
                registry: &registry,
                base: EntityModel::EMPTY,
                tenant: None,
            },
        );
        assert!(
            findings.iter().any(|d| d.code.as_str()
                == "object_type.validation.invalid_invariant_expression"
                && d.message.contains(refusal)),
            "{label} must remain fail-closed: {findings:?}"
        );
    }
    Ok(())
}

fn interface_envelope(
    artifact_id: &str,
    name: &str,
    interface: &serde_json::Value,
) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": artifact_id,
        "kind": "entity",
        "namespace": "toy",
        "name": name,
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "authoring_sdk", "sourcePath": "test.ts" },
        "payload": {
            "entityVersion": "2.0",
            "interface": interface
        }
    }))?)
}

fn receipt_sources_for(artifacts: &[ArtifactEnvelope]) -> TestResult<ReceiptSources> {
    let values = artifacts
        .iter()
        .map(|artifact| {
            let wire = serde_json::to_value(artifact)?;
            RuntimeValue::from_json(wire).map_err(|err| format!("runtime value: {err:?}").into())
        })
        .collect::<TestResult<Vec<_>>>()?;
    ReceiptSources::new(&values, &[]).map_err(|err| format!("receipt sources: {err:?}").into())
}

/// Exact `norn.expr.env/2` type-environment hash of `core.Conversion` from
/// `origin/main` (without `decimalBindingOwners`, under `HashProfile::Norn1`).
const MAIN_CONVERSION_ENV_V2_SHA256: &str =
    "4c603de583ae4b5c0c3932fadd7492e495136fd4f84f68b30dd96c5108ad5942";

/// Exact `norn-checker/receipt@2` content hash minted under `origin/main`'s
/// `norn.expr.env/2` preimage for `core.Conversion`.
const MAIN_CONVERSION_RECEIPT_V2_SHA256: &str =
    "06c5fd6351f85b2e1c8e604ccffe4a4b2c2666f90a02147e3730669d178f0d88";

fn with_type_env(body: &str, version: u32, sha256: &str) -> TestResult<String> {
    let mut doc: serde_json::Value = serde_json::from_str(body)?;
    doc.as_object_mut()
        .ok_or("receipt must be a JSON object")?
        .insert(
            "typeEnv".to_owned(),
            json!({ "id": "norn.expr.env", "version": version, "sha256": sha256 }),
        );
    Ok(String::from_utf8(norn_canonical::canonical_json_of(&doc)?)?)
}

#[test]
fn retained_env_v2_decimal_binding_receipt_verifies_and_relabelling_to_v3_refuses() -> TestResult {
    let conversion = interface_envelope(
        "core.Conversion.interface",
        "Conversion",
        &json!({
            "name": "core.Conversion",
            "properties": [
                { "id": "input", "type": { "kind": "decimal-binding", "group": "conversion" } },
                { "id": "output", "type": { "kind": "decimal-binding", "group": "conversion" } },
                { "id": "loss", "type": { "kind": "decimal-binding", "group": "conversion" } }
            ],
            "invariants": [
                {
                    "id": "conserve",
                    "expression": "self.input == self.output + self.loss",
                    "message": "conversion balances"
                }
            ]
        }),
    )?;
    let artifacts = [conversion];
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };

    let checked =
        check_artifact_set_with_receipt(&receipt_sources_for(&artifacts)?, &context, &limits)?;
    assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
    let fresh_env = checked
        .receipt
        .type_env
        .as_ref()
        .ok_or("fresh receipt must carry typeEnv")?;
    assert_eq!(fresh_env.version, 3);
    assert_eq!(fresh_env.version, norn_expr::TYPE_ENV_VERSION);
    assert_ne!(fresh_env.sha256, MAIN_CONVERSION_ENV_V2_SHA256);
    let fresh_body = String::from_utf8(checked.receipt.canonical_json()?)?;
    let fresh_hash = admission_receipt_sha256(&fresh_body)?;
    verify_admission_receipt(&fresh_body, &fresh_hash, &artifacts, &[], &limits)?;

    // Historical main-era norn.expr.env/2 receipt pinned to origin/main's literal
    // digest (without decimalBindingOwners) must verify and recover by hash.
    let derived = ScopedView::uniform(&artifacts, &BTreeSet::new())
        .receipt_env(&limits)
        .map_err(|err| format!("derive env: {err:?}"))?;
    let v2_bytes = String::from_utf8(derived.canonical_json_at_version(TypeEnvVersion::V2)?)?;
    let v3_bytes = String::from_utf8(derived.canonical_json_at_version(TypeEnvVersion::V3)?)?;
    assert!(!v2_bytes.contains("decimalBindingOwners"));
    assert!(v3_bytes.contains("decimalBindingOwners"));
    let v2_ref = derived.reference_at_version(TypeEnvVersion::V2)?;
    assert_eq!(v2_ref.version, 2);
    assert_eq!(v2_ref.sha256, MAIN_CONVERSION_ENV_V2_SHA256);

    let retained_v2_body = with_type_env(&fresh_body, 2, MAIN_CONVERSION_ENV_V2_SHA256)?;
    assert_eq!(
        admission_receipt_sha256(&retained_v2_body)?,
        MAIN_CONVERSION_RECEIPT_V2_SHA256
    );
    verify_admission_receipt(
        &retained_v2_body,
        MAIN_CONVERSION_RECEIPT_V2_SHA256,
        &artifacts,
        &[],
        &limits,
    )?;
    assert_eq!(
        recover_legacy_admission_receipt(
            MAIN_CONVERSION_RECEIPT_V2_SHA256,
            &artifacts,
            &[],
            &limits
        )?,
        retained_v2_body
    );

    // Relabelling a historical /2 hash as /3 must refuse.
    let relabelled_body = with_type_env(&fresh_body, 3, MAIN_CONVERSION_ENV_V2_SHA256)?;
    let relabelled_hash = admission_receipt_sha256(&relabelled_body)?;
    assert!(
        verify_admission_receipt(&relabelled_body, &relabelled_hash, &artifacts, &[], &limits)
            .is_err(),
        "relabelled /2 hash claiming /3 must refuse"
    );
    Ok(())
}

#[test]
fn new_env_v3_receipts_distinguish_inherited_vs_redeclared_decimal_binding_owners() -> TestResult {
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let parent = interface_envelope(
        "toy.Parent.interface",
        "Parent",
        &json!({
            "name": "toy.Parent",
            "properties": [
                { "id": "x", "type": { "kind": "decimal-binding", "group": "g" } },
                { "id": "y", "type": { "kind": "decimal-binding", "group": "g" } }
            ]
        }),
    )?;
    let child_inherited = interface_envelope(
        "toy.Child.interface",
        "Child",
        &json!({
            "name": "toy.Child",
            "extends": ["toy.Parent"],
            "properties": []
        }),
    )?;
    let child_redeclared = interface_envelope(
        "toy.Child.interface",
        "Child",
        &json!({
            "name": "toy.Child",
            "extends": ["toy.Parent"],
            "properties": [
                { "id": "x", "type": { "kind": "decimal-binding", "group": "g" } }
            ]
        }),
    )?;

    let set_inherited = [parent.clone(), child_inherited];
    let set_redeclared = [parent, child_redeclared];
    let inherited_checked =
        check_artifact_set_with_receipt(&receipt_sources_for(&set_inherited)?, &context, &limits)?;
    let redeclared_checked =
        check_artifact_set_with_receipt(&receipt_sources_for(&set_redeclared)?, &context, &limits)?;
    assert!(inherited_checked.receipt.admitted);
    assert!(redeclared_checked.receipt.admitted);

    let inherited_ref = inherited_checked
        .receipt
        .type_env
        .as_ref()
        .ok_or("inherited receipt missing typeEnv")?;
    let redeclared_ref = redeclared_checked
        .receipt
        .type_env
        .as_ref()
        .ok_or("redeclared receipt missing typeEnv")?;
    assert_eq!(inherited_ref.version, 3);
    assert_eq!(redeclared_ref.version, 3);
    assert_ne!(
        inherited_ref.sha256, redeclared_ref.sha256,
        "norn.expr.env/3 receipts must distinguish inherited vs redeclared DecimalBinding owners"
    );

    let inherited_v2 = ScopedView::uniform(&set_inherited, &BTreeSet::new())
        .receipt_env(&limits)
        .map_err(|err| format!("derive inherited: {err:?}"))?
        .reference_at_version(TypeEnvVersion::V2)?;
    let redeclared_v2 = ScopedView::uniform(&set_redeclared, &BTreeSet::new())
        .receipt_env(&limits)
        .map_err(|err| format!("derive redeclared: {err:?}"))?
        .reference_at_version(TypeEnvVersion::V2)?;
    assert_eq!(
        inherited_v2, redeclared_v2,
        "historical /2 projection stays unchanged without decimalBindingOwners"
    );

    for (receipt, set) in [
        (&inherited_checked.receipt, set_inherited.as_slice()),
        (&redeclared_checked.receipt, set_redeclared.as_slice()),
    ] {
        let body = String::from_utf8(receipt.canonical_json()?)?;
        let hash = admission_receipt_sha256(&body)?;
        verify_admission_receipt(&body, &hash, set, &[], &limits)?;
    }
    Ok(())
}

#[test]
fn core_commitment_and_claim_disjointness_is_enforced_by_checker() -> TestResult {
    let mut base = vec![value_types::core_pack()?, value_types::std_pack()?];
    for raw in [
        include_str!("../../../registry/packs/rea/artifacts/core.Agent.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Resource.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Commitment.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Claim.interface.json"),
    ] {
        base.push(serde_json::from_str(raw)?);
    }

    let promise_iface: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "kind": "entity",
        "artifactId": "test.Promise.interface",
        "version": "0.1.0",
        "namespace": "test",
        "name": "Promise",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system", "sourcePath": "tests/core_disjoint" },
        "payload": {
            "entityVersion": "2.0",
            "interface": {
                "name": "test.Promise",
                "extends": ["core.Commitment"]
            }
        }
    }))?;
    let impossible_iface: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "kind": "entity",
        "artifactId": "test.PromiseAndClaim.interface",
        "version": "0.1.0",
        "namespace": "test",
        "name": "PromiseAndClaim",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system", "sourcePath": "tests/core_disjoint" },
        "payload": {
            "entityVersion": "2.0",
            "interface": {
                "name": "test.PromiseAndClaim",
                "extends": ["test.Promise", "core.Claim"]
            }
        }
    }))?;

    let registry = BTreeSet::new();
    let findings = check_artifact_set(
        &[promise_iface, impossible_iface],
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant: None,
        },
    );
    assert!(
        findings
            .iter()
            .any(|d| d.code.as_str() == norn_checker::interfaces::codes::DISJOINT_VIOLATION),
        "Commitment ⊓ Claim = ∅ must be refused by norn-checker, got: {findings:?}"
    );
    Ok(())
}
