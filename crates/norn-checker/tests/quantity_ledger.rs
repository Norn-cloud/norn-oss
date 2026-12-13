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

use norn_checker::quantity_ledger::validate_ledger_pack;
use norn_ir::quantity_ledger::{
    LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerLayerIr, LedgerLegIr, LedgerOntologyArtifactPin,
    LedgerPackIr, LedgerParameterIr, LedgerTemplateIr, LedgerUnitIr, LinearAmountIr, LinearTermIr,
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
    let mass = unit_id == "kg" || unit_id == "litre";
    let kind = if mass { "mass" } else { "count" };
    LedgerUnitIr {
        unit_term_id: format!("norn.measure.unit.{unit_id}"),
        quantity_kind_term_id: format!("norn.measure.quantity-kind.{kind}"),
        unit_id,
        precision,
    }
}

use serde::Deserialize;

const SHARED_FIXTURES: &str = include_str!("fixtures/quantity-ledger.json");

#[derive(Debug, Deserialize)]
struct FixtureCase {
    id: String,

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
    let layer_id = id.into();
    LedgerLayerIr { layer_id }
}

fn fixture_pack(case: &FixtureCase) -> LedgerPackIr {
    let mut account_units = BTreeMap::<&str, BTreeSet<String>>::new();
    let (mut units, mut layers, mut legs) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for (index, leg) in case.legs.iter().enumerate() {
        let allowed = account_units.entry(&leg.account).or_default();
        allowed.insert(leg.unit_id.clone());
        units.insert(leg.unit_id.clone());
        layers.insert(leg.layer.as_str());
        legs.push(LedgerLegIr {
            leg_id: format!("leg-{index}"),
            account_id: leg.account.clone(),
            unit_id: leg.unit_id.clone(),
            layer: leg.layer.clone(),
            amount: amount(0, leg.amount.to_string(), Vec::new()),
        });
    }
    let accounts = account_units.into_iter().map(|(id, set)| account(id, set));
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: format!("fixture.{}", case.id),
        ontology_artifact: ontology_pin(),
        units: units.into_iter().map(|id| ledger_unit(id, 0)).collect(),
        accounts: accounts.collect(),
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

#[test]
fn shared_fixture_cases_enforce_unit_and_layer_partitioning() {
    let corpus: serde_json::Value = serde_json::from_str(SHARED_FIXTURES).expect("corpus");
    let cases: Vec<FixtureCase> = serde_json::from_value(corpus["cases"].clone()).expect("cases");
    norn_testkit::finite::check_property(&cases, |case| {
        let mut totals = BTreeMap::new();
        for leg in &case.legs {
            let total = totals.entry((&leg.unit_id, &leg.layer)).or_insert(0i128);
            *total = total.checked_add(leg.amount).expect("bounded amounts");
        }
        let balanced = totals.values().all(|v| *v == 0);
        let validation = validate_ledger_pack(&fixture_pack(case));
        assert_eq!(validation.ok, balanced, "{}", case.id);
        assert_eq!(validation.certificates.is_empty(), !balanced);
    });
}
type LegTerms<'a> = (&'a str, &'a [(&'a str, i128)]);

pub(super) fn fixed_pack(parameters: &[&str], legs: &[LegTerms<'_>]) -> LedgerPackIr {
    let legs = legs
        .iter()
        .map(|(id, terms)| {
            let terms = terms.iter().map(|(id, coeff)| term(id, &coeff.to_string()));
            LedgerLegIr {
                leg_id: (*id).into(),
                account_id: format!("account-{id}"),
                unit_id: "each".into(),
                layer: "posted".into(),
                amount: amount(0, "0".into(), terms.collect()),
            }
        })
        .collect::<Vec<_>>();
    let accounts = legs.iter().map(|l| account(&l.account_id, ["each".into()]));
    let parameters = parameters.iter().map(|p| parameter(p, 0, "1", "1"));
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: "pack.bounds".into(),
        ontology_artifact: ontology_pin(),
        units: vec![ledger_unit("each".into(), 0)],
        layers: vec![layer("posted")],
        accounts: accounts.collect(),
        templates: vec![LedgerTemplateIr {
            template_id: "move".into(),
            parameters: parameters.collect(),
            legs,
        }],
    }
}
