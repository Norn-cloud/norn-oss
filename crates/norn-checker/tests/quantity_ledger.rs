#![allow(
    clippy::expect_used,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "fixture-oriented contract tests use explicit panic-on-broken-fixture assertions"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::quantity_ledger::{
    compile_ledger_pack, diagnostic_codes, evaluate_ledger_template, ledger_pack_sha256,
    ledger_unit_bindings_sha256, seal_ledger_pack, validate_ledger_pack,
    verify_conservation_certificate,
};
use norn_ir::quantity_ledger::{
    LEDGER_PACK_CHECKER_VERSION, LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerLayerIr,
    LedgerLegIr, LedgerOntologyArtifactPin, LedgerPackIr, LedgerParameterIr, LedgerParameterValue,
    LedgerTemplateIr, LedgerUnitIr, LinearAmountIr, LinearTermIr,
};

pub(super) fn ontology_pin() -> LedgerOntologyArtifactPin {
    LedgerOntologyArtifactPin {
        artifact_id: "norn.ontology-pack.quantity-units".to_string(),
        artifact_version: "0.1.0".to_string(),
        artifact_sha256: "45be55780443fa2ece436ba8ab89107dd4ffcef5388beb3d332142c033ecf7d1"
            .to_string(),
    }
}

fn ledger_unit(unit_id: String, precision: u8) -> LedgerUnitIr {
    LedgerUnitIr {
        unit_term_id: format!("norn.measure.unit.{unit_id}"),
        quantity_kind_term_id: if unit_id == "kg" || unit_id == "litre" {
            "norn.measure.quantity-kind.mass".to_string()
        } else {
            "norn.measure.quantity-kind.count".to_string()
        },
        unit_id,
        precision,
    }
}
use serde::Deserialize;

const SHARED_FIXTURES: &str = include_str!("fixtures/quantity-ledger.json");

#[derive(Debug, Deserialize)]
struct FixtureCorpus {
    cases: Vec<FixtureCase>,
}

#[derive(Debug, Deserialize)]
struct FixtureCase {
    id: String,
    expect: String,
    legs: Vec<FixtureLeg>,
}

#[derive(Debug, Deserialize)]
struct FixtureLeg {
    account: String,
    unit_id: String,
    layer: String,
    amount: i128,
}

fn account(id: &str, units: impl IntoIterator<Item = String>) -> LedgerAccountIr {
    LedgerAccountIr {
        funding: norn_ir::quantity_ledger::LedgerFundingPolicy::Gross,
        account_id: id.into(),
        allowed_unit_ids: units.into_iter().collect(),
    }
}

fn layer(id: &str) -> LedgerLayerIr {
    LedgerLayerIr {
        layer_id: id.into(),
    }
}

fn fixture_pack(case: &FixtureCase) -> LedgerPackIr {
    let mut account_units = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut units = BTreeSet::new();
    let mut layers = BTreeSet::new();
    let legs = case
        .legs
        .iter()
        .enumerate()
        .map(|(index, leg)| {
            account_units
                .entry(&leg.account)
                .or_default()
                .insert(leg.unit_id.clone());
            units.insert(leg.unit_id.clone());
            layers.insert(leg.layer.as_str());
            LedgerLegIr {
                leg_id: format!("leg-{index}"),
                account_id: leg.account.clone(),
                unit_id: leg.unit_id.clone(),
                layer: leg.layer.clone(),
                amount: amount(0, leg.amount.to_string(), Vec::new()),
            }
        })
        .collect();
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: format!("fixture.{}", case.id),
        ontology_artifact: ontology_pin(),
        units: units.into_iter().map(|id| ledger_unit(id, 0)).collect(),
        accounts: account_units
            .into_iter()
            .map(|(id, units)| account(id, units))
            .collect(),
        layers: layers.into_iter().map(layer).collect(),
        templates: vec![LedgerTemplateIr {
            template_id: case.id.clone(),
            parameters: Vec::new(),
            legs,
        }],
    }
}

fn parameter(id: &str, scale: u8, min: &str, max: &str) -> LedgerParameterIr {
    LedgerParameterIr {
        parameter_id: id.into(),
        scale,
        min_unscaled: min.into(),
        max_unscaled: max.into(),
    }
}

fn amount(result_scale: u8, constant_unscaled: String, terms: Vec<LinearTermIr>) -> LinearAmountIr {
    LinearAmountIr {
        result_scale,
        constant_unscaled,
        constant_scale: 0,
        terms,
    }
}

fn term(parameter: &str, coefficient: &str) -> LinearTermIr {
    LinearTermIr {
        parameter_id: parameter.into(),
        coefficient_unscaled: coefficient.into(),
        coefficient_scale: 0,
    }
}

pub(super) fn two_leg_pack(
    pack_id: &str,
    template_id: &str,
    unit_term_id: &str,
    min_unscaled: &str,
    destination: (&str, &str),
) -> LedgerPackIr {
    let accounts = ["warehouse-a", "warehouse-b"];
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.to_string(),
        pack_id: pack_id.to_string(),
        ontology_artifact: ontology_pin(),
        units: vec![LedgerUnitIr {
            unit_term_id: unit_term_id.to_string(),
            ..ledger_unit("kg".to_string(), 2)
        }],
        accounts: accounts.map(|id| account(id, ["kg".into()])).into(),
        layers: vec![layer("posted")],
        templates: vec![LedgerTemplateIr {
            template_id: template_id.into(),
            parameters: vec![parameter("quantity", 2, min_unscaled, "1000000")],
            legs: [("source", "-1"), destination]
                .into_iter()
                .zip(accounts)
                .map(|((leg_id, coefficient), account_id)| LedgerLegIr {
                    leg_id: leg_id.to_string(),
                    account_id: account_id.to_string(),
                    unit_id: "kg".to_string(),
                    layer: "posted".to_string(),
                    amount: amount(2, "0".into(), vec![term("quantity", coefficient)]),
                })
                .collect(),
        }],
    }
}

fn symbolic_pack(right_coefficient: &str) -> LedgerPackIr {
    two_leg_pack(
        "pack.symbolic",
        "move",
        "norn.measure.unit.kg",
        "-1000000",
        ("target", right_coefficient),
    )
}

#[test]
fn shared_fixture_cases_enforce_unit_and_layer_partitioning() {
    let corpus: FixtureCorpus =
        serde_json::from_str(SHARED_FIXTURES).expect("shared fixture must remain valid JSON");
    for case in &corpus.cases {
        let validation = validate_ledger_pack(&fixture_pack(case));
        if case.expect == "accept" {
            assert!(
                validation.ok,
                "fixture {} should pass: {:#?}",
                case.id, validation.diagnostics
            );
            assert_ne!(validation.certificates, []);
        } else {
            assert!(!validation.ok, "fixture {} should be rejected", case.id);
            assert_eq!(validation.certificates, []);
            assert!(
                validation
                    .diagnostics
                    .iter()
                    .any(|diagnostic| { diagnostic.code == diagnostic_codes::UNBALANCED_CONSTANT })
            );
        }
    }
}

#[test]
fn symbolic_coefficients_balance_for_every_declared_parameter_value() {
    let validation = validate_ledger_pack(&symbolic_pack("1"));
    assert!(validation.ok, "{:#?}", validation.diagnostics);
    assert_eq!(validation.certificates.len(), 1);
    assert_eq!(
        validation.certificates[0].checker_version,
        LEDGER_PACK_CHECKER_VERSION
    );
    assert_eq!(
        validation.certificates[0]
            .parameter_residuals_unscaled
            .get("quantity")
            .map(String::as_str),
        Some("0")
    );
}

#[track_caller]
fn assert_code(diagnostics: &[norn_ir::Diagnostic], code: &str, path: Option<&str>) {
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == code && path.is_none_or(|path| d.path.as_deref() == Some(path))),
        "{code} at {path:?}: {diagnostics:#?}"
    );
}

#[test]
fn rejects_bad_ontology_pins_and_unit_bindings() {
    use diagnostic_codes::{
        DUPLICATE_UNIT_TERM, EMPTY_ONTOLOGY_ARTIFACT_ID, EMPTY_ONTOLOGY_ARTIFACT_VERSION,
        EMPTY_QUANTITY_KIND_TERM, EMPTY_UNIT_TERM, INCONSISTENT_DIMENSION_BINDING,
        INVALID_ONTOLOGY_ARTIFACT_SHA256, INVALID_QUANTITY_KIND_TERM, INVALID_UNIT_TERM,
        NON_EXACT_ONTOLOGY_ARTIFACT_ID, NON_EXACT_ONTOLOGY_ARTIFACT_VERSION,
    };
    let base = serde_json::to_value(symbolic_pack("1")).expect("pack encodes");
    for (pointer, value, code) in [
        (
            "/ontologyArtifact/artifactId",
            "",
            EMPTY_ONTOLOGY_ARTIFACT_ID,
        ),
        (
            "/ontologyArtifact/artifactId",
            "*",
            NON_EXACT_ONTOLOGY_ARTIFACT_ID,
        ),
        (
            "/ontologyArtifact/artifactVersion",
            "",
            EMPTY_ONTOLOGY_ARTIFACT_VERSION,
        ),
        (
            "/ontologyArtifact/artifactVersion",
            "^0.1",
            NON_EXACT_ONTOLOGY_ARTIFACT_VERSION,
        ),
        (
            "/ontologyArtifact/artifactSha256",
            "ABC",
            INVALID_ONTOLOGY_ARTIFACT_SHA256,
        ),
        ("/units/0/unitTermId", "", EMPTY_UNIT_TERM),
        ("/units/0/unitTermId", "unit wildcard *", INVALID_UNIT_TERM),
        ("/units/0/quantityKindTermId", "", EMPTY_QUANTITY_KIND_TERM),
        (
            "/units/0/quantityKindTermId",
            "dimension *",
            INVALID_QUANTITY_KIND_TERM,
        ),
        (
            "/units/0/quantityKindTermId",
            "norn.measure.unit.kg",
            INCONSISTENT_DIMENSION_BINDING,
        ),
    ] {
        let mut wire = base.clone();
        *wire.pointer_mut(pointer).expect(pointer) = value.into();
        let pack = serde_json::from_value(wire).expect("well-formed wire");
        let refusal = validate_ledger_pack(&pack);
        assert!(!refusal.ok && refusal.certificates.is_empty(), "{code}");
        assert_code(&refusal.diagnostics, code, None);
    }
    let mut pack = symbolic_pack("1");
    let mut dup = ledger_unit("gram".into(), 2);
    dup.unit_term_id = pack.units[0].unit_term_id.clone();
    pack.units.push(dup);
    let refusal = validate_ledger_pack(&pack);
    assert!(!refusal.ok && refusal.certificates.is_empty());
    assert_code(&refusal.diagnostics, DUPLICATE_UNIT_TERM, None);

    let mut wire = base;
    wire["units"][0]["conversionFactor"] = 1000.into();
    serde_json::from_value::<LedgerPackIr>(wire)
        .expect_err("conversion field outside closed surface");
}

#[test]
fn different_dimensions_cannot_balance_or_substitute_after_sealing() {
    let original = symbolic_pack("1");
    let seal = seal_ledger_pack(&original).expect("baseline mass pack must seal");
    let certificate = seal.certificates()[0].clone();
    assert_eq!(certificate.unit_term_id, original.units[0].unit_term_id);
    assert_eq!(
        certificate.quantity_kind_term_id,
        original.units[0].quantity_kind_term_id
    );

    let mut cross_dimension = original.clone();
    cross_dimension.units.push(LedgerUnitIr {
        unit_id: "hour".to_string(),
        unit_term_id: "norn.measure.unit.hour".to_string(),
        quantity_kind_term_id: "norn.measure.quantity-kind.duration".to_string(),
        precision: 2,
    });
    cross_dimension.accounts[1].allowed_unit_ids = vec!["hour".to_string()];
    cross_dimension.templates[0].legs[1].unit_id = "hour".to_string();
    let cross_validation = validate_ledger_pack(&cross_dimension);
    assert!(!cross_validation.ok);
    assert!(
        cross_validation
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.code == diagnostic_codes::UNBALANCED_COEFFICIENT })
    );

    for kind in ["count", "duration", "ratio"] {
        let mut substituted = original.clone();
        substituted.units[0].quantity_kind_term_id = format!("norn.measure.quantity-kind.{kind}");
        assert_ne!(
            ledger_pack_sha256(&original),
            ledger_pack_sha256(&substituted),
            "{kind}"
        );
        assert_ne!(
            ledger_unit_bindings_sha256(&original),
            ledger_unit_bindings_sha256(&substituted),
            "{kind}"
        );
        verify_conservation_certificate(&substituted, &certificate)
            .expect_err("a certificate cannot be reused after dimension substitution");
    }
}

#[test]
fn account_registry_binds_every_leg_to_an_allowed_unit() {
    type Case = (fn(&mut LedgerPackIr), &'static str, &'static str);
    let cases: [Case; 3] = [
        (
            |p| p.templates[0].legs[0].account_id = "warehouse-missing".to_string(),
            diagnostic_codes::UNKNOWN_ACCOUNT,
            "templates[0].legs[0].accountId",
        ),
        (
            |p| {
                p.units.push(ledger_unit("litre".to_string(), 2));
                p.accounts[0].allowed_unit_ids = vec!["litre".to_string()];
            },
            diagnostic_codes::ACCOUNT_UNIT_MISMATCH,
            "templates[0].legs[0].unitId",
        ),
        (
            |p| {
                p.accounts[0]
                    .allowed_unit_ids
                    .push("unregistered-unit".to_string())
            },
            diagnostic_codes::ACCOUNT_UNKNOWN_UNIT,
            "accounts[0].allowedUnitIds[1]",
        ),
    ];
    for (mutate, code, path) in cases {
        let mut pack = symbolic_pack("1");
        mutate(&mut pack);
        assert!(
            validate_ledger_pack(&pack)
                .diagnostics
                .iter()
                .any(|d| d.code == code && d.path.as_deref() == Some(path))
        );
    }
}

#[test]
fn runtime_evaluator_uses_sealed_bounds_scale_and_coefficients() {
    let compiled = compile_ledger_pack(&symbolic_pack("1")).expect("balanced pack compiles");
    let evaluate = |scale, unscaled: &str| {
        evaluate_ledger_template(
            &compiled,
            "move",
            &[LedgerParameterValue {
                parameter_id: "quantity".into(),
                scale,
                unscaled: unscaled.into(),
            }],
        )
    };
    let result = evaluate(2, "12345").expect("in-bound exact input evaluates");
    assert_eq!(result.legs.len(), 2);
    for (leg, amount) in result.legs.iter().zip(["-12345", "12345"]) {
        assert_eq!(leg.amount_unscaled, amount);
        assert_eq!(leg.unit_precision, 2);
    }
    for (scale, value, code) in [
        (1, "123", diagnostic_codes::INPUT_SCALE_MISMATCH),
        (2, "1000001", diagnostic_codes::INPUT_OUT_OF_BOUNDS),
    ] {
        assert_code(
            &evaluate(scale, value).expect_err("invalid runtime input"),
            code,
            None,
        );
    }
}

#[test]
fn rejects_bad_version_numbers_scales_and_leg_metadata() {
    use diagnostic_codes::{
        BOUND_OVERFLOW, DUPLICATE_LEG, INVALID_INTEGER, NON_CANONICAL_INTEGER,
        TERM_SCALE_EXCEEDS_RESULT, UNKNOWN_LAYER, UNSUPPORTED_IR_VERSION,
    };
    let base = serde_json::to_value(symbolic_pack("1")).expect("pack encodes");
    for (pointer, value, code, path) in [
        (
            "/irVersion",
            serde_json::json!("99.0"),
            UNSUPPORTED_IR_VERSION,
            Some("irVersion"),
        ),
        (
            "/templates/0/legs/0/amount/terms/0/coefficientScale",
            serde_json::json!(1),
            TERM_SCALE_EXCEEDS_RESULT,
            Some("templates[0].legs[0].amount.terms[0].coefficientScale"),
        ),
        (
            "/templates/0/legs/0/amount/constantUnscaled",
            serde_json::json!("not-an-integer"),
            INVALID_INTEGER,
            None,
        ),
    ] {
        let mut wire = base.clone();
        *wire.pointer_mut(pointer).expect(pointer) = value;
        let pack: LedgerPackIr = serde_json::from_value(wire).expect("well-formed wire");
        let findings = validate_ledger_pack(&pack).diagnostics;
        assert_code(&findings, code, path);
        if code == UNSUPPORTED_IR_VERSION {
            assert!(compile_ledger_pack(&pack).is_err());
        }
        if code == INVALID_INTEGER {
            assert!(!findings.iter().any(|d| d.code == BOUND_OVERFLOW));
        }
    }
    let mut pack = symbolic_pack("1");
    assert_eq!(
        serde_json::from_value::<LedgerPackIr>(base).expect("pack round-trip"),
        pack
    );
    pack.templates[0].parameters[0] = parameter("quantity", 2, "-00", "-1");
    assert_code(
        &validate_ledger_pack(&pack).diagnostics,
        NON_CANONICAL_INTEGER,
        Some("templates[0].parameters[0].minUnscaled"),
    );
    pack.templates[0].legs[1].leg_id = "source".into();
    pack.templates[0].legs[1].layer = "undeclared".into();
    let findings = validate_ledger_pack(&pack).diagnostics;
    for code in [DUPLICATE_LEG, UNKNOWN_LAYER] {
        assert_code(&findings, code, None);
    }
}

#[test]
fn one_coefficient_perturbation_is_rejected_symbolically() {
    let refusal = validate_ledger_pack(&symbolic_pack("2"));
    assert!(!refusal.ok && refusal.certificates.is_empty());
    assert!(refusal.diagnostics.iter().any(|d| {
        d.code == diagnostic_codes::UNBALANCED_COEFFICIENT
            && d.message.contains("parameter `quantity`")
            && d.path.as_deref() == Some("templates[0]")
    }));
}

type LegTerms<'a> = (&'a str, &'a [(&'a str, i128)]);

pub(super) fn fixed_pack(parameters: &[&str], legs: &[LegTerms<'_>]) -> LedgerPackIr {
    let legs = legs
        .iter()
        .map(|(id, terms)| LedgerLegIr {
            leg_id: (*id).into(),
            account_id: format!("account-{id}"),
            unit_id: "each".into(),
            layer: "posted".into(),
            amount: amount(
                0,
                "0".into(),
                terms
                    .iter()
                    .map(|(id, coeff)| term(id, &coeff.to_string()))
                    .collect(),
            ),
        })
        .collect::<Vec<_>>();
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: "pack.bounds".into(),
        ontology_artifact: ontology_pin(),
        units: vec![ledger_unit("each".into(), 0)],
        layers: vec![layer("posted")],
        accounts: legs
            .iter()
            .map(|leg| account(&leg.account_id, ["each".into()]))
            .collect(),
        templates: vec![LedgerTemplateIr {
            template_id: "move".into(),
            parameters: parameters
                .iter()
                .map(|id| parameter(id, 0, "1", "1"))
                .collect(),
            legs,
        }],
    }
}

#[test]
fn seal_checks_bounds_in_sorted_runtime_parameter_order() {
    let max = i128::MAX;
    let pack = fixed_pack(
        &["a", "b", "c"],
        &[
            ("left", &[("a", max), ("c", -max), ("b", 1)]),
            ("right", &[("a", -max), ("c", max), ("b", -1)]),
        ],
    );
    let refusal = validate_ledger_pack(&pack);
    assert!(!refusal.ok && refusal.certificates.is_empty());
    assert!(
        refusal
            .diagnostics
            .iter()
            .any(|d| d.code == diagnostic_codes::BOUND_OVERFLOW
                && d.message.contains("compiled runtime evaluation order"))
    );
    assert!(compile_ledger_pack(&pack).is_err());
    let max = max.to_string();
    let mut bounds = fixed_pack(
        &["quantity"],
        &[
            ("source", &[("quantity", -1)]),
            ("target", &[("quantity", 2)]),
        ],
    );
    bounds.templates[0].parameters[0] = parameter("quantity", 0, &max, &max);
    assert_code(
        &validate_ledger_pack(&bounds).diagnostics,
        diagnostic_codes::BOUND_OVERFLOW,
        None,
    );
}

#[test]
fn pack_diagnostics_keep_first_findings_and_refuse_at_count_or_json_byte_budget() {
    use norn_checker::quantity_ledger::{MAX_LEDGER_DIAGNOSTIC_BYTES, MAX_LEDGER_DIAGNOSTICS};
    for pack_id in [
        "pack.bounded".to_string(),
        "e\u{301}".repeat(4_096),
        "\\".repeat(2_048),
        "x".repeat(131_072),
    ] {
        let mut candidate = symbolic_pack("1");
        candidate.pack_id = pack_id;
        let unit_id = candidate.units[0].unit_id.clone();
        candidate.accounts[0].allowed_unit_ids = vec![unit_id; 16_000];
        let refusal = compile_ledger_pack(&candidate).expect_err("duplicate units must refuse");
        assert!(!refusal.ok && refusal.certificates.is_empty());
        assert!(refusal.diagnostics.len() <= MAX_LEDGER_DIAGNOSTICS);
        let bytes = serde_json::to_vec(&refusal.diagnostics).expect("diagnostic JSON");
        assert!(bytes.len() <= MAX_LEDGER_DIAGNOSTIC_BYTES);
        let last = refusal.diagnostics.last().expect("typed marker");
        assert_eq!(last.code, diagnostic_codes::TOO_MANY_DIAGNOSTICS);
        assert!(last.artifact_id.is_none());
        if candidate.pack_id == "pack.bounded" {
            assert_eq!(refusal.diagnostics.len(), MAX_LEDGER_DIAGNOSTICS);
            for (index, diagnostic) in refusal.diagnostics[..MAX_LEDGER_DIAGNOSTICS - 1]
                .iter()
                .enumerate()
            {
                assert_eq!(diagnostic.code, diagnostic_codes::ACCOUNT_DUPLICATE_UNIT);
                assert_eq!(
                    diagnostic.path,
                    Some(format!("accounts[0].allowedUnitIds[{}]", index + 1))
                );
            }
        } else {
            assert!(refusal.diagnostics.len() < MAX_LEDGER_DIAGNOSTICS);
        }
        assert_eq!(validate_ledger_pack(&candidate), refusal);
    }
}

#[test]
fn cons_linear_auto_lowering_certifies_sealed_pack_without_altering_digests() {
    use norn_checker::obligations::conservation::{
        Failure, InstalledActions, certify_ledger_pack, certify_ledger_pack_ir,
        certify_ledger_pack_seal, certify_quantity_actions,
    };
    use norn_ir::{
        ActionQuantityEffect, ActionQuantityOperation, ActionQuantityParameter, ActionRoot,
        WholeNumber,
    };

    let pack = symbolic_pack("1");
    let pack_digest_before = ledger_pack_sha256(&pack);
    let seal = seal_ledger_pack(&pack).expect("balanced pack seals");
    let cert =
        certify_ledger_pack(seal.compiled()).expect("sealed pack certifies via CONS-LINEAR-1");
    assert_eq!(cert.pack_id, "pack.symbolic");
    assert_eq!(cert.pack_sha256, None);
    assert_eq!(cert.templates_checked, 1);
    assert_eq!(cert.coordinates_checked, 2);
    assert_eq!(cert.partitions_checked, 1);
    assert_eq!(seal.compiled().certify_conservation(), Ok(cert));
    let seal_cert = certify_ledger_pack_seal(&seal).expect("seal certifies with pack digest");
    assert_eq!(seal_cert.pack_sha256.as_deref(), Some(seal.pack_sha256()));
    assert_eq!(certify_ledger_pack_ir(&pack), Ok(seal_cert));
    assert_eq!(ledger_pack_sha256(&pack), pack_digest_before);

    let unbalanced = symbolic_pack("2");
    assert!(matches!(
        certify_ledger_pack_ir(&unbalanced),
        Err(Failure::Unbalanced { ref writer, column: 0, .. }) if writer == "move"
    ));

    let ledgers = BTreeMap::from([("stock".to_string(), seal.compiled().clone())]);
    let mk_action = |id: &str, op: ActionQuantityOperation| {
        let mut a: ActionRoot = serde_json::from_value(serde_json::json!({
            "actionId": id, "scopeRequired": ["orgId", "environmentId"], "idempotent": false,
            "ledgered": true, "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}
        }))
        .expect("action");
        a.quantity_effect = Some(ActionQuantityEffect {
            ledger_id: "stock".to_string(),
            balance_versions_field: Some("balanceVersions".to_string()),
            operation: op,
        });
        a
    };
    let reserve = mk_action(
        "stock.reserve_move",
        ActionQuantityOperation::Reserve {
            reservation_id_field: "reservationId".to_string(),
            template_id: "move".to_string(),
            parameters: BTreeMap::from([(
                "quantity".to_string(),
                ActionQuantityParameter {
                    field: "qty".to_string(),
                    scale: WholeNumber(2),
                },
            )]),
            ttl_ms: WholeNumber(30_000),
        },
    );
    let post = mk_action(
        "stock.post_move",
        ActionQuantityOperation::PostReservation {
            reservation_id_field: "reservationId".to_string(),
            posting_id_field: "postingId".to_string(),
        },
    );
    let actions_cert =
        certify_quantity_actions(&[reserve, post], &ledgers, &InstalledActions::none())
            .expect("quantity actions certify");
    assert_eq!(
        (actions_cert.actions_checked, actions_cert.templates_checked),
        (2, 2)
    );
}
