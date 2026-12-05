#[path = "../../../registry/core/src/value_types.rs"]
mod value_types;

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::receipt::{
    ReceiptSources, admission_receipt_sha256, check_artifact_set_with_receipt,
    recover_legacy_admission_receipt, verify_admission_receipt,
};
use norn_checker::{
    ArtifactValidation, EntityArtifactSetContext, check_artifact_set, check_property_type_defs,
};
use norn_expr::env::TypeEnvVersion;
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, PropertyTypeCatalogRootV2, PropertyTypeDef,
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

fn interface_envelope(
    artifact_id: &str,
    name: &str,
    interface: &serde_json::Value,
) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(
        ir::Envelope::draft(artifact_id, "entity", "toy", name, "0.1.0")
            .active()
            .authored(Some("test.ts"))
            .payload(ir::interface(json!(interface))),
    )?)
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
                ir::invariant("conserve", "self.input == self.output + self.loss", "conversion balances")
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
        &ir::object_type(
            "toy.Parent",
            json!([
                { "id": "x", "type": { "kind": "decimal-binding", "group": "g" } },
                { "id": "y", "type": { "kind": "decimal-binding", "group": "g" } }
            ]),
        ),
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

    let promise_iface: ArtifactEnvelope = serde_json::from_value(
        ir::Envelope::draft(
            "test.Promise.interface",
            "entity",
            "test",
            "Promise",
            "0.1.0",
        )
        .active()
        .provenance(json!({ "source": "system", "sourcePath": "tests/core_disjoint" }))
        .payload(ir::interface(json!({
            "name": "test.Promise",
            "extends": ["core.Commitment"]
        }))),
    )?;
    let impossible_iface: ArtifactEnvelope = serde_json::from_value(
        ir::Envelope::draft(
            "test.PromiseAndClaim.interface",
            "entity",
            "test",
            "PromiseAndClaim",
            "0.1.0",
        )
        .active()
        .provenance(json!({ "source": "system", "sourcePath": "tests/core_disjoint" }))
        .payload(ir::interface(json!({
            "name": "test.PromiseAndClaim",
            "extends": ["test.Promise", "core.Claim"]
        }))),
    )?;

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
