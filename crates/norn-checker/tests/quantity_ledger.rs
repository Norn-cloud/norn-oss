#![allow(clippy::expect_used, clippy::pedantic, reason = "fixtures")]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
use norn_checker::quantity_ledger::validate_ledger_pack;
use norn_ir::quantity_ledger::{
    LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerLayerIr, LedgerLegIr, LedgerOntologyArtifactPin,
    LedgerPackIr, LedgerParameterIr, LedgerTemplateIr, LedgerUnitIr, LinearAmountIr, LinearTermIr,
};
use std::collections::{BTreeMap, BTreeSet};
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
use crate::checker_fixture::{hegel, ints};
use norn_testkit::hegel::generators as gs;
type Leg = (&'static str, &'static str, &'static str, i128);
pub(super) fn account(id: &str, units: impl IntoIterator<Item = String>) -> LedgerAccountIr {
    LedgerAccountIr {
        funding: norn_ir::quantity_ledger::LedgerFundingPolicy::Gross,
        account_id: id.into(),
        allowed_unit_ids: units.into_iter().collect(),
    }
}
pub(super) fn layer(id: &str) -> LedgerLayerIr {
    let layer_id = id.into();
    LedgerLayerIr { layer_id }
}
fn fixture_pack(legs: &[Leg]) -> LedgerPackIr {
    let mut account_units = BTreeMap::<&str, BTreeSet<String>>::new();
    let (mut units, mut layers, mut out) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for (index, &(acct, unit, lyr, amt)) in legs.iter().enumerate() {
        account_units.entry(acct).or_default().insert(unit.into());
        units.insert(unit);
        layers.insert(lyr);
        out.push(LedgerLegIr {
            leg_id: format!("leg-{index}"),
            account_id: acct.into(),
            unit_id: unit.into(),
            layer: lyr.into(),
            amount: amount(0, amt.to_string(), Vec::new()),
        });
    }
    let accounts = account_units.into_iter().map(|(id, set)| account(id, set));
    let units = units.into_iter().map(|id| ledger_unit(id.into(), 0));
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: "property.partitioning".into(),
        ontology_artifact: ontology_pin(),
        units: units.collect(),
        accounts: accounts.collect(),
        layers: layers.into_iter().map(layer).collect(),
        templates: vec![LedgerTemplateIr {
            template_id: "partitioning".into(),
            parameters: Vec::new(),
            legs: out,
        }],
    }
}
pub(super) fn parameter(id: &str, scale: u8, min: &str, max: &str) -> LedgerParameterIr {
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
fn totals(legs: &[Leg]) -> BTreeMap<(&'static str, &'static str), i128> {
    legs.iter().fold(BTreeMap::new(), |mut out, &(_, u, l, a)| {
        let s = out.entry((u, l)).or_insert(0i128);
        *s = s.checked_add(a).expect("bounded");
        out
    })
}
#[test]
fn shared_fixture_cases_enforce_unit_and_layer_partitioning() {
    let accts = ["source", "target", "conversion", "rounding"];
    let units = ["USD-cent", "EUR-cent", "kg-mg", "item-each", "hour-ms"];
    let layers = ["posted", "pending"];
    hegel(128, |tc| {
        let p = |xs: &[&'static str]| tc.draw(gs::sampled_from(xs.to_vec()));
        let amt = || i128::from(tc.draw(ints::<i16>(-10_000, 10_000)));
        let n = tc.draw(ints::<usize>(2, 4));
        let mut legs: Vec<Leg> = (0..n)
            .map(|_| (p(&accts), p(&units), p(&layers), amt()))
            .collect();
        if tc.draw(gs::booleans()) {
            let close = totals(&legs).into_iter().filter(|&(_, s)| s != 0);
            legs.extend(close.map(|((u, l), s)| ("closing", u, l, s.checked_neg().expect("neg"))));
        }
        if tc.draw(gs::booleans()) {
            legs.push(("rounding", p(&units), p(&layers), 0));
        }
        let ok = totals(&legs).values().all(|v| *v == 0);
        let r = validate_ledger_pack(&fixture_pack(&legs));
        assert_eq!((r.ok, r.certificates.is_empty()), (ok, !ok), "{legs:?}");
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
