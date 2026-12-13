#[path = "../../../registry/core/src/value_types.rs"]
mod value_types;

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::receipt::{
    ReceiptSources, admission_receipt_sha256, check_artifact_set_with_receipt,
    verify_admission_receipt,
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

#[test]
#[rustfmt::skip]
fn abstract_decimal_binding_invariant_is_rejected_without_concrete_units() -> TestResult {
    let artifacts = [interface_envelope("core.Conversion.interface", "Conversion",
        &serde_json::from_str(include_str!("fixtures/abstract-conversion.json"))?)?];
    let context = EntityArtifactSetContext { registry: &BTreeSet::new(), base: &[], tenant: None };
    let checked = check_artifact_set_with_receipt(&receipt_sources_for(&artifacts)?, &context, &ResourceLimitProfile::norn_limits_v1())?;
    assert!(!checked.receipt.admitted, "abstract decimal binding lacks concrete units");
    assert!(checked.diagnostics.iter().any(|d| d.code == "object_type.validation.invalid_invariant_expression"), "{:?}", checked.diagnostics);
    Ok(())
}

#[test]
#[rustfmt::skip]
fn currency_presence_does_not_authorize_numeric_reads() -> TestResult {
    let decimal = json!({"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"});
    let read = json!({"id":0,"ty":{"kind":"option","inner":decimal},"op":{"kind":"read","path":{"alias":"self","property":"price"}}});
    let present = json!({"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}});
    let amount = json!({"id":2,"ty":decimal,"op":{"kind":"unwrap","value":0}});
    let zero = json!({"id":3,"ty":decimal,"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}});
    let positive = json!({"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":2,"rhs":3}});
    let branch = json!({"id":5,"ty":{"kind":"bool"},"op":{"kind":"if","cond":1,"then":{"lets":[amount,zero,positive],"result":4},"otherwise":{"lets":[],"result":1}}});
    for (body, allowed) in [(json!({"lets":[read,present],"result":1}), true), (json!({"lets":[read,present,branch],"result":5}), false)] {
        let interface = serde_json::from_value(json!({"name":"test.Price","properties":[
            {"id":"price","type":{"kind":"decimal","scale":6,"currencySource":{"links":[],"property":"currency"}},"constraints":{"nullable":true}},
            {"id":"currency","type":{"kind":"enum","values":[{"value":"USD"},{"value":"EUR"}]}}],
            "invariants":[ir::with_body("price_check",&body,"price")]}))?;
        let diagnostics = norn_checker::check_interface_local(&interface);
        assert_eq!(diagnostics.is_empty(), allowed, "{diagnostics:?}");
        if !allowed { assert!(diagnostics.iter().any(|d| d.message.contains("only presence tests")), "{diagnostics:?}"); }
    }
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
    let binding = |id| ir::property(id, json!({"kind": "decimal-binding", "group": "g"}));
    let parent = interface_envelope(
        "toy.Parent.interface",
        "Parent",
        &ir::object_type("toy.Parent", json!([binding("x"), binding("y")])),
    )?;
    let mut references = Vec::new();
    for properties in [json!([]), json!([binding("x")])] {
        let child = interface_envelope(
            "toy.Child.interface",
            "Child",
            &json!({
                "name": "toy.Child", "extends": ["toy.Parent"], "properties": properties,
            }),
        )?;
        let artifacts = [parent.clone(), child];
        let checked =
            check_artifact_set_with_receipt(&receipt_sources_for(&artifacts)?, &context, &limits)?;
        assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
        let v3 = checked
            .receipt
            .type_env
            .as_ref()
            .ok_or("admitted receipt must carry typeEnv")?;
        assert_eq!(v3.version, 3);

        let body = String::from_utf8(checked.receipt.canonical_json()?)?;
        let hash = admission_receipt_sha256(&body)?;
        verify_admission_receipt(&body, &hash, &artifacts, &[], &limits)?;
        let v2 = ScopedView::uniform(&artifacts, &registry)
            .receipt_env(&limits)
            .map_err(|err| format!("derive env: {err:?}"))?
            .reference_at_version(TypeEnvVersion::V2)?;
        references.push((v2, v3.sha256.clone()));
    }
    let [(inherited_v2, inherited_v3), (redeclared_v2, redeclared_v3)] = references.as_slice()
    else {
        return Err("expected inherited and redeclared bindings".into());
    };
    assert_eq!(
        inherited_v2, redeclared_v2,
        "v2 has no decimalBindingOwners"
    );
    assert_ne!(
        inherited_v3, redeclared_v3,
        "v3 distinguishes decimal binding owners"
    );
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

    let interface = |name, parents: &[&str]| {
        serde_json::from_value(
            ir::Envelope::draft(
                &format!("test.{name}.interface"),
                "entity",
                "test",
                name,
                "0.1.0",
            )
            .active()
            .provenance(json!({"source": "system", "sourcePath": "tests/core_disjoint"}))
            .payload(ir::interface(
                json!({"name": format!("test.{name}"), "extends": parents}),
            )),
        )
    };
    let promise_iface = interface("Promise", &["core.Commitment"])?;
    let impossible_iface = interface("PromiseAndClaim", &["test.Promise", "core.Claim"])?;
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
