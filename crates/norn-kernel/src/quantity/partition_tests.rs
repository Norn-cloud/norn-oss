use std::collections::BTreeMap;

use norn_ir::quantity_ledger::{
    EvaluatedLedgerLeg, LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerFundingPolicy,
    LedgerLayerIr, LedgerOntologyArtifactPin, LedgerPackIr, LedgerUnitIr, QUANTITY_CELL_VERSION,
    QuantityBalanceVersion, QuantityOperation, QuantityRequest,
};

use super::{
    OriginalPostingState, QuantityBalance, QuantityError, QuantityKey, QuantityPlan,
    QuantityPosting, QuantityState, prepare_quantity,
};

type Unit = (&'static str, &'static str, &'static str, u8);
type Leg = (&'static str, &'static str, &'static str, u8, i128);

const KG: Unit = ("kg", "qudt:unit:KiloGM", "qudt:qk:Mass", 3);
const UNITS: [Unit; 3] = [
    KG,
    ("lb", "qudt:unit:LB", "qudt:qk:Mass", 3),
    ("usd", "iso4217:USD", "qudt:qk:Currency", 2),
];
const KG_OUT: Leg = ("alice", "kg", "actual", 3, -50);

fn key(acct: &str, u: &str, layer: &str) -> QuantityKey {
    QuantityKey {
        account: acct.into(),
        unit: u.into(),
        layer: layer.into(),
    }
}

fn bal(version: u64, posted: &str) -> QuantityBalance {
    QuantityBalance {
        version,
        posted: posted.into(),
        held: "0".into(),
    }
}

fn rev(units: &[Unit], rows: &[Leg]) -> Result<QuantityPlan, QuantityError> {
    let (mut legs, mut balances, mut balance_versions) = (Vec::new(), BTreeMap::new(), Vec::new());
    for (i, &(acct, u, layer, prec, amt)) in rows.iter().enumerate() {
        let k = key(acct, u, layer);
        if balances.insert(k, bal(1, "1000")).is_none() {
            balance_versions.push(QuantityBalanceVersion {
                account: acct.into(),
                unit: u.into(),
                layer: layer.into(),
                version: 1,
            });
        }
        legs.push(EvaluatedLedgerLeg {
            leg_id: format!("l{i}"),
            account_id: acct.into(),
            unit_id: u.into(),
            layer: layer.into(),
            unit_precision: prec,
            amount_unscaled: amt.to_string(),
        });
    }
    let req = QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: "warehouse".into(),
        balance_versions,
        operation: QuantityOperation::Reverse {
            original_id: "post-1".into(),
            posting_id: "rev-1".into(),
        },
    };
    let layer = |id: &str| LedgerLayerIr {
        layer_id: id.into(),
    };
    let state = QuantityState {
        version: 1,
        pack: Some(LedgerPackIr {
            ir_version: LEDGER_PACK_IR_VERSION.into(),
            pack_id: "warehouse-units".into(),
            ontology_artifact: LedgerOntologyArtifactPin {
                artifact_id: "urn:norn:ontology:units".into(),
                artifact_version: "1.0.0".into(),
                artifact_sha256: "0".repeat(64),
            },
            units: units
                .iter()
                .map(|&(id, term, kind, precision)| LedgerUnitIr {
                    unit_id: id.into(),
                    unit_term_id: term.into(),
                    quantity_kind_term_id: kind.into(),
                    precision,
                })
                .collect(),
            accounts: ["alice", "bob"]
                .map(|id| LedgerAccountIr {
                    account_id: id.into(),
                    allowed_unit_ids: ["kg", "lb", "usd"].map(str::to_owned).into(),
                    funding: LedgerFundingPolicy::Gross,
                })
                .into(),
            layers: vec![layer("actual"), layer("forecast")],
            templates: Vec::new(),
        }),
        balances,
        original: OriginalPostingState::Active(QuantityPosting {
            legs,
            reverses: None,
        }),
        ..QuantityState::default()
    };
    prepare_quantity(&req, &state, 50)
}

#[test]
fn valid_separate_partitions_accept_with_net_zero_and_healthy_state() -> Result<(), QuantityError> {
    let plan = rev(
        &UNITS,
        &[
            KG_OUT,
            ("bob", "kg", "actual", 3, 50),
            ("alice", "kg", "forecast", 3, -20),
            ("bob", "kg", "forecast", 3, 20),
            ("alice", "lb", "actual", 3, -30),
            ("bob", "lb", "actual", 3, 30),
            ("alice", "usd", "actual", 2, -400),
            ("bob", "usd", "actual", 2, 400),
        ],
    )?;
    assert_eq!(plan.version, 2);
    assert_eq!(plan.reservation, None);
    let (id, posting) = plan.posting.as_ref().ok_or(QuantityError::Corrupt)?;
    assert_eq!(id, "rev-1");
    assert_eq!(posting.reverses.as_deref(), Some("post-1"));
    let mut nets = BTreeMap::new();
    for leg in &posting.legs {
        let amt = leg.amount_unscaled.parse::<i128>();
        let amt = amt.map_err(|_e| QuantityError::Corrupt)?;
        let k = (leg.unit_id.as_str(), leg.layer.as_str());
        let net = nets.entry(k).or_insert(0_i128);
        *net = net.checked_add(amt).ok_or(QuantityError::Overflow)?;
    }
    assert_eq!(nets.len(), 4);
    assert_eq!(plan.balances.len(), 8);
    for (u, l, a, b) in [
        ("kg", "actual", "1050", "950"),
        ("kg", "forecast", "1020", "980"),
        ("lb", "actual", "1030", "970"),
        ("usd", "actual", "1400", "600"),
    ] {
        assert_eq!(nets.get(&(u, l)), Some(&0_i128));
        assert_eq!(plan.balances.get(&key("alice", u, l)), Some(&bal(2, a)));
        assert_eq!(plan.balances.get(&key("bob", u, l)), Some(&bal(2, b)));
    }
    Ok(())
}

#[test]
fn cross_layer_and_same_dimension_cancellation_reject_invalid_contract() {
    for rows in [
        [KG_OUT, ("bob", "kg", "forecast", 3, 50)],
        [KG_OUT, ("bob", "lb", "actual", 3, 50)],
    ] {
        let err = rev(&UNITS, &rows).err();
        assert_eq!(err, Some(QuantityError::InvalidContract));
    }
}

#[test]
fn wrong_leg_precision_and_corrupt_unit_bindings_reject_corrupt() {
    let wrong = [KG_OUT, ("bob", "kg", "actual", 2, 50)];
    assert_eq!(rev(&UNITS, &wrong).err(), Some(QuantityError::Corrupt));
    let pair = [KG_OUT, ("bob", "kg", "actual", 3, 50)];
    for bad in [
        vec![KG, ("kg", "qudt:unit:GM", "qudt:qk:Mass", 3)],
        vec![KG, ("kg", "qudt:unit:KiloGM", "qudt:qk:Force", 3)],
        vec![("kg", "", "qudt:qk:Mass", 3)],
        vec![("kg", "qudt:unit:KiloGM", "", 3)],
    ] {
        assert_eq!(rev(&bad, &pair).err(), Some(QuantityError::Corrupt));
    }
}
