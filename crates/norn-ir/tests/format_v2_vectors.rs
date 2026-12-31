use std::collections::BTreeMap;

use norn_ir::qualified_ref::{CellId, QualifiedFactRef};
use norn_ir::{
    ArtifactKind, CanonicalDefinitionPreimage, CommitEnvelopeV2, DOMAIN_DECISION_INPUT, Decimal,
    EpochHeader, EpochTransitionRecord, FORMAT_TAG, LogicalConsumedClaim, LogicalDefinitionVersion,
    LogicalEffectRecord, LogicalFactMutation, LogicalFactOp, LogicalMarkingAssignment,
    LogicalMarkingOp, LogicalOutboxIntent, LogicalQuantityDelta, LogicalReceiptRef,
    LogicalStateSnapshot, LogicalTimerEffect, LogicalTimerOp, MarkingId, MigrationRecord,
    ObjectTypeName, PageRoot, PropertyId, ReceiptEnvelopeV2, RuntimeValue, SCREEN_IR_V1_VERSION,
    SemanticChangeOp, SplitForwardingRecord, TransitionId, UtcTimestamp, canonical_commitment_hex,
    check_utc_timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

const CANONICAL_V15_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/canonical_v15_export.json");
const LAYOUT_A_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/layout_a_export.json");
const LAYOUT_B_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/layout_b_export.json");
const PLANTED_LIE_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/planted_lie_export.json");
const MULTI_EPOCH_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/epoch_transitions_v14_v15_v16.json");
const SPLIT_DRILL_JSON: &str =
    include_str!("../../../verification/format-v2/vectors/split_drill_export.json");

const DOMAIN_LEGACY_COMMIT_V14: &[u8] = b"norn.legacy_commit/14\0";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitEnvelopeV14Fixture {
    format: String,
    cell_id: CellId,
    epoch: u64,
    commit_seq: u64,
    prev_commit_hash: String,
    model_hash: String,
    effect_digest: String,
    state_root: String,
    decision_input_digest: Option<String>,
    recorded_at_utc: UtcTimestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitEntryV14Fixture {
    envelope: CommitEnvelopeV14Fixture,
    effect: LogicalEffectRecord,
    commit_hash: String,
    #[serde(default)]
    decision_input: Option<RuntimeValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpochV14Fixture {
    header: EpochHeader,
    commits: Vec<CommitEntryV14Fixture>,
    chain_root: String,
    logical_state_root: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitEntryV2Fixture {
    envelope: CommitEnvelopeV2,
    effect: LogicalEffectRecord,
    commit_hash: String,
    #[serde(default)]
    decision_input: Option<RuntimeValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptEntryFixture {
    envelope: ReceiptEnvelopeV2,
    receipt_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MigrationEntryFixture {
    record: MigrationRecord,
    migration_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpochV2Fixture {
    header: EpochHeader,
    commits: Vec<CommitEntryV2Fixture>,
    #[serde(default)]
    receipts: Vec<ReceiptEntryFixture>,
    #[serde(default)]
    migrations: Vec<MigrationEntryFixture>,
    chain_root: String,
    logical_state_root: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MultiEpochCheckpointsFixture {
    after_epoch14: LogicalStateSnapshot,
    after_epoch15: LogicalStateSnapshot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MultiEpochBundleFixture {
    epochs: Vec<Box<RawValue>>,
    transitions: Vec<EpochTransitionRecord>,
    transition_digests: Vec<String>,
    checkpoint_snapshots: MultiEpochCheckpointsFixture,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplitBundleFixture {
    origin_cell: EpochV2Fixture,
    target_cell: EpochV2Fixture,
    split_forwardings: Vec<SplitForwardingRecord>,
    split_digests: Vec<String>,
    raw_historical_receipts_pre_split: Vec<String>,
}

fn verify_v14_epoch_fixture(
    fixture: &EpochV14Fixture,
) -> Result<LogicalStateSnapshot, Box<dyn std::error::Error>> {
    assert_eq!(
        fixture.header.genesis_hash,
        fixture.header.expected_genesis_hash()?
    );
    let mut state = LogicalStateSnapshot::empty();
    let mut prev_hash = fixture.header.genesis_hash.clone();

    for entry in &fixture.commits {
        assert_eq!(entry.envelope.cell_id, fixture.header.cell_id);
        assert_eq!(entry.envelope.epoch, fixture.header.epoch);
        assert_eq!(entry.envelope.prev_commit_hash, prev_hash);

        let normalized = entry.effect.normalize_for_cell(&fixture.header.cell_id)?;
        let computed_effect = normalized.canonical_hash_for_cell(&fixture.header.cell_id)?;
        assert_eq!(entry.envelope.effect_digest, computed_effect);

        state = state.apply_normalized_effect(&fixture.header.cell_id, &normalized)?;
        assert_eq!(entry.envelope.state_root, state.compute_state_root()?);

        if let Some(decision_input) = &entry.decision_input {
            let expected_input_digest =
                canonical_commitment_hex(DOMAIN_DECISION_INPUT, decision_input)?;
            assert_eq!(
                entry.envelope.decision_input_digest.as_deref(),
                Some(expected_input_digest.as_str())
            );
        }

        let computed_commit_hash =
            canonical_commitment_hex(DOMAIN_LEGACY_COMMIT_V14, &entry.envelope)?;
        assert_eq!(entry.commit_hash, computed_commit_hash);
        prev_hash = computed_commit_hash;
    }

    assert_eq!(fixture.chain_root, prev_hash);
    assert_eq!(fixture.logical_state_root, state.compute_state_root()?);
    Ok(state)
}

fn verify_v2_epoch_fixture(
    fixture: &EpochV2Fixture,
    initial_state: LogicalStateSnapshot,
) -> Result<LogicalStateSnapshot, Box<dyn std::error::Error>> {
    assert_eq!(
        fixture.header.genesis_hash,
        fixture.header.expected_genesis_hash()?
    );
    let mut state = initial_state;
    let mut prev_hash = fixture.header.genesis_hash.clone();

    for entry in &fixture.commits {
        assert_eq!(entry.envelope.cell_id, fixture.header.cell_id);
        assert_eq!(entry.envelope.epoch, fixture.header.epoch);
        assert_eq!(entry.envelope.prev_commit_hash, prev_hash);

        let normalized = entry.effect.normalize_for_cell(&fixture.header.cell_id)?;
        let computed_effect = normalized.canonical_hash_for_cell(&fixture.header.cell_id)?;
        assert_eq!(entry.envelope.effect_digest, computed_effect);

        state = state.apply_normalized_effect(&fixture.header.cell_id, &normalized)?;
        let computed_state_root = state.compute_state_root()?;
        assert_eq!(entry.envelope.state_root, computed_state_root);

        if let Some(decision_input) = &entry.decision_input {
            let expected_input_digest =
                canonical_commitment_hex(DOMAIN_DECISION_INPUT, decision_input)?;
            assert_eq!(
                entry.envelope.decision_input_digest.as_deref(),
                Some(expected_input_digest.as_str())
            );
        }

        let computed_commit_hash = entry.envelope.commit_hash()?;
        assert_eq!(entry.commit_hash, computed_commit_hash);
        prev_hash = computed_commit_hash;
    }

    assert_eq!(fixture.chain_root, prev_hash);
    assert_eq!(fixture.logical_state_root, state.compute_state_root()?);

    for rcpt in &fixture.receipts {
        assert_eq!(rcpt.envelope.receipt_hash()?, rcpt.receipt_hash);
        let commit_entry = fixture
            .commits
            .iter()
            .find(|c| c.envelope.commit_seq == rcpt.envelope.commit_seq)
            .ok_or("receipt references missing commit")?;
        assert_eq!(
            commit_entry.envelope.receipt_digest.as_deref(),
            Some(rcpt.envelope.core_digest()?.as_str())
        );
    }

    let mut committed_mig_digests: Vec<String> = fixture
        .commits
        .iter()
        .filter_map(|c| c.envelope.migration_digest.clone())
        .collect();
    let mut exported_mig_digests: Vec<String> = Vec::with_capacity(fixture.migrations.len());
    for mig in &fixture.migrations {
        let computed = mig.record.commitment_hex()?;
        assert_eq!(computed, mig.migration_hash);
        exported_mig_digests.push(computed);
    }
    committed_mig_digests.sort();
    exported_mig_digests.sort();
    assert_eq!(committed_mig_digests, exported_mig_digests);

    Ok(state)
}

#[test]
fn rust_matches_canonical_v15_and_layout_vectors() -> Result<(), Box<dyn std::error::Error>> {
    let canonical: EpochV2Fixture = serde_json::from_str(CANONICAL_V15_JSON)?;
    assert_eq!(canonical.header.format, FORMAT_TAG);
    assert!(!canonical.migrations.is_empty());
    let has_rename = canonical.migrations.iter().any(|m| {
        m.record
            .operations
            .iter()
            .any(|op| matches!(op, SemanticChangeOp::RenameField { .. }))
    });
    assert!(has_rename);

    let expected_default = Decimal::parse("12.345678901234567891")?;
    let has_exact_fractional_default = canonical.migrations.iter().any(|m| {
        m.record.operations.iter().any(|op| {
            matches!(
                op,
                SemanticChangeOp::AddField {
                    default_value: Some(RuntimeValue::Number(dec)),
                    ..
                } if *dec == expected_default
            )
        })
    });
    assert!(has_exact_fractional_default);

    verify_v2_epoch_fixture(&canonical, LogicalStateSnapshot::empty())?;

    let mut bad_fmt_commit = canonical
        .commits
        .first()
        .ok_or("missing commit")?
        .envelope
        .clone();
    bad_fmt_commit.format = "norn.commit/unknown".to_owned();
    assert!(bad_fmt_commit.commit_hash().is_err());

    let layout_a: EpochV2Fixture = serde_json::from_str(LAYOUT_A_JSON)?;
    let layout_b: EpochV2Fixture = serde_json::from_str(LAYOUT_B_JSON)?;
    verify_v2_epoch_fixture(&layout_a, LogicalStateSnapshot::empty())?;
    verify_v2_epoch_fixture(&layout_b, LogicalStateSnapshot::empty())?;
    assert_eq!(layout_a.chain_root, layout_b.chain_root);
    assert_eq!(layout_a.logical_state_root, layout_b.logical_state_root);

    let planted: EpochV2Fixture = serde_json::from_str(PLANTED_LIE_JSON)?;
    verify_v2_epoch_fixture(&planted, LogicalStateSnapshot::empty())?;
    Ok(())
}

#[test]
fn rust_matches_all_epochs_v14_v15_v16_and_split_vectors() -> Result<(), Box<dyn std::error::Error>>
{
    let bundle: MultiEpochBundleFixture = serde_json::from_str(MULTI_EPOCH_JSON)?;
    assert_eq!(bundle.epochs.len(), 3);
    assert_eq!(bundle.transitions.len(), 2);
    assert_eq!(bundle.transition_digests.len(), 2);

    let v14: EpochV14Fixture =
        serde_json::from_str(bundle.epochs.first().ok_or("missing epoch 14")?.get())?;
    let v15: EpochV2Fixture =
        serde_json::from_str(bundle.epochs.get(1).ok_or("missing epoch 15")?.get())?;
    let v16: EpochV2Fixture =
        serde_json::from_str(bundle.epochs.get(2).ok_or("missing epoch 16")?.get())?;

    let state_14 = verify_v14_epoch_fixture(&v14)?;
    assert_eq!(state_14, bundle.checkpoint_snapshots.after_epoch14);

    let t14_15 = bundle
        .transitions
        .first()
        .ok_or("missing transition 14->15")?;
    let pinned_t14_15 = bundle
        .transition_digests
        .first()
        .ok_or("missing digest 14->15")?;
    assert_eq!(t14_15.commitment_hex()?, *pinned_t14_15);
    assert_eq!(state_14.compute_state_root()?, t14_15.logical_state_root);

    let state_15 = verify_v2_epoch_fixture(&v15, state_14)?;
    assert_eq!(state_15, bundle.checkpoint_snapshots.after_epoch15);

    let t15_16 = bundle
        .transitions
        .get(1)
        .ok_or("missing transition 15->16")?;
    let pinned_t15_16 = bundle
        .transition_digests
        .get(1)
        .ok_or("missing digest 15->16")?;
    assert_eq!(t15_16.commitment_hex()?, *pinned_t15_16);
    assert_eq!(state_15.compute_state_root()?, t15_16.logical_state_root);

    verify_v2_epoch_fixture(&v16, state_15)?;

    let split: SplitBundleFixture = serde_json::from_str(SPLIT_DRILL_JSON)?;
    verify_v2_epoch_fixture(&split.origin_cell, LogicalStateSnapshot::empty())?;
    verify_v2_epoch_fixture(&split.target_cell, LogicalStateSnapshot::empty())?;
    let forwarding = split
        .split_forwardings
        .first()
        .ok_or("missing split forwarding record")?;
    let pinned_split = split.split_digests.first().ok_or("missing split digest")?;
    assert_eq!(forwarding.commitment_hex()?, *pinned_split);

    let local_ref = QualifiedFactRef::local(
        ObjectTypeName("retail.Order".to_owned()),
        "ord-200".to_owned(),
    );
    assert_eq!(
        forwarding.resolve_current_owner(&local_ref, &forwarding.from_cell),
        Some(&forwarding.to_cell)
    );
    assert_eq!(
        split.raw_historical_receipts_pre_split.len(),
        split.origin_cell.receipts.len()
    );
    for raw in &split.raw_historical_receipts_pre_split {
        let parsed: ReceiptEntryFixture = serde_json::from_str(raw)?;
        assert_eq!(parsed.envelope.receipt_hash()?, parsed.receipt_hash);
    }
    Ok(())
}

#[test]
fn state_root_nfc_delimiter_collision_and_unit_preservation()
-> Result<(), Box<dyn std::error::Error>> {
    let cell = CellId::parse("cell-collision-01")?;
    let order_ty = ObjectTypeName("retail.Order".to_owned());

    let mut eff_a = LogicalEffectRecord::default();
    eff_a.consumed_claims.push(LogicalConsumedClaim {
        target: QualifiedFactRef::local(order_ty.clone(), "k|x"),
        claim_id: "y".to_owned(),
        mode: "exclusive".to_owned(),
    });
    let mut eff_b = LogicalEffectRecord::default();
    eff_b.consumed_claims.push(LogicalConsumedClaim {
        target: QualifiedFactRef::local(order_ty.clone(), "k"),
        claim_id: "x|y".to_owned(),
        mode: "exclusive".to_owned(),
    });
    let root_a = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_a.normalize_for_cell(&cell)?)?
        .compute_state_root()?;
    let root_b = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_b.normalize_for_cell(&cell)?)?
        .compute_state_root()?;
    assert_ne!(root_a, root_b);

    let mut eff_kg = LogicalEffectRecord::default();
    eff_kg.quantity_deltas.push(LogicalQuantityDelta {
        target: QualifiedFactRef::local(order_ty.clone(), "ord-1"),
        pool_id: "stock".to_owned(),
        property: PropertyId("weight".to_owned()),
        delta: Decimal::from(1_i64),
        unit: Some("kg".to_owned()),
    });
    let mut eff_each = LogicalEffectRecord::default();
    eff_each.quantity_deltas.push(LogicalQuantityDelta {
        target: QualifiedFactRef::local(order_ty.clone(), "ord-1"),
        pool_id: "stock".to_owned(),
        property: PropertyId("weight".to_owned()),
        delta: Decimal::from(1_i64),
        unit: Some("each".to_owned()),
    });
    let root_kg = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_kg.normalize_for_cell(&cell)?)?
        .compute_state_root()?;
    let root_each = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_each.normalize_for_cell(&cell)?)?
        .compute_state_root()?;
    assert_ne!(root_kg, root_each);

    let mut nfc_values = BTreeMap::new();
    nfc_values.insert("label".to_owned(), RuntimeValue::String("z".to_owned()));
    let mut eff_nfc = LogicalEffectRecord::default();
    eff_nfc.facts.push(LogicalFactMutation {
        op: LogicalFactOp::Create,
        target: QualifiedFactRef::local(order_ty.clone(), "\u{00e9}"),
        property: None,
        value: None,
        values: Some(nfc_values.clone()),
        lifecycle: None,
        transition: None,
    });
    let mut eff_nfd = LogicalEffectRecord::default();
    eff_nfd.facts.push(LogicalFactMutation {
        op: LogicalFactOp::Create,
        target: QualifiedFactRef::local(order_ty, "e\u{0301}"),
        property: None,
        value: None,
        values: Some(nfc_values),
        lifecycle: None,
        transition: None,
    });
    let snap_nfc = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_nfc.normalize_for_cell(&cell)?)?;
    let snap_nfd = LogicalStateSnapshot::empty()
        .apply_normalized_effect(&cell, &eff_nfd.normalize_for_cell(&cell)?)?;
    assert_eq!(
        snap_nfc.compute_state_root()?,
        snap_nfd.compute_state_root()?
    );
    let snap_dedup =
        snap_nfc.apply_normalized_effect(&cell, &eff_nfd.normalize_for_cell(&cell)?)?;
    assert_eq!(snap_dedup.facts.len(), 1);
    assert_eq!(
        snap_dedup.compute_state_root()?,
        snap_nfc.compute_state_root()?
    );
    Ok(())
}

#[test]
fn rust_enforces_decimal_bounds_wire_strictness_and_page_root()
-> Result<(), Box<dyn std::error::Error>> {
    let sum_1 =
        Decimal::parse("8")?.checked_add(Decimal::parse("-0.1234567890123456789012345678")?);
    assert_eq!(
        sum_1,
        Some(Decimal::parse("7.8765432109876543210987654322")?)
    );
    let sum_2 =
        Decimal::parse("7922816252")?.checked_add(Decimal::parse("-0.6000000000000000001")?);
    assert_eq!(
        sum_2,
        Some(Decimal::parse("7922816251.3999999999999999999")?)
    );
    let sum_overflow =
        Decimal::parse("7922816251426433759354395033.5")?.checked_add(Decimal::parse("0.5")?);
    assert!(sum_overflow.is_none());

    let extra_null_op = r#"{"op":"tighten_law","lawId":"retail.law1","actionId":null}"#;
    assert!(serde_json::from_str::<SemanticChangeOp>(extra_null_op).is_err());

    let forbidden_default_op = concat!(
        r#"{"op":"add_field","objectType":"retail.Order","propertyId":"meta","#,
        r#""propertyType":"json","defaultValue":{"nested":[{"world":1}]}}"#
    );
    assert!(serde_json::from_str::<SemanticChangeOp>(forbidden_default_op).is_err());

    for bad in [
        "",
        "0",
        "0000",
        "00000000000000000000000000000000",
        "00000000-0000-0000-0000-000000000000",
        "UPPER",
    ] {
        assert!(CellId::parse(bad).is_err());
    }

    let page_json = serde_json::json!({
        "version": SCREEN_IR_V1_VERSION,
        "id": "orders-overview",
        "title": "Orders Overview",
        "source": { "objectType": "retail.Order" },
        "definition": { "artifactId": "page.orders.overview" },
        "nodes": [{ "id": "root", "kind": "table", "props": { "density": "compact" } }],
        "actions": [{
            "id": "approve",
            "actionId": "retail.approve_order",
            "targetNodeId": "root"
        }],
        "groups": [{ "id": "main", "nodeIds": ["root"] }],
        "themeHint": "neutral"
    });
    let decoded: PageRoot = serde_json::from_value(page_json)?;
    assert_eq!(decoded.version, SCREEN_IR_V1_VERSION);
    assert_eq!(decoded.nodes.len(), 1);
    Ok(())
}

#[test]
fn rust_enforces_single_writer_and_forbidden_keys() -> Result<(), Box<dyn std::error::Error>> {
    let cell = CellId::parse("cell-guard-01")?;
    let foreign_cell = CellId::parse("cell-foreign-02")?;
    let order_ty = ObjectTypeName("retail.Order".to_owned());

    let mut eff_foreign = LogicalEffectRecord::default();
    eff_foreign.facts.push(LogicalFactMutation {
        op: LogicalFactOp::Delete,
        target: QualifiedFactRef::qualified(foreign_cell, order_ty.clone(), "ord-1"),
        property: None,
        value: None,
        values: None,
        lifecycle: None,
        transition: None,
    });
    assert!(eff_foreign.normalize_for_cell(&cell).is_err());
    assert!(eff_foreign.commitment_hex(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_foreign.normalize_for_hash(&cell))
            .is_err()
    );

    let mut eff_forbidden_set = LogicalEffectRecord::default();
    eff_forbidden_set.facts.push(LogicalFactMutation {
        op: LogicalFactOp::Set,
        target: QualifiedFactRef::local(order_ty.clone(), "ord-1"),
        property: Some(PropertyId("world".to_owned())),
        value: Some(RuntimeValue::String("leak".to_owned())),
        values: None,
        lifecycle: None,
        transition: None,
    });
    assert!(eff_forbidden_set.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_set.normalize_for_hash(&cell))
            .is_err()
    );

    let mut eff_forbidden_marking = LogicalEffectRecord::default();
    eff_forbidden_marking
        .markings
        .push(LogicalMarkingAssignment {
            op: LogicalMarkingOp::Apply,
            target: QualifiedFactRef::local(order_ty.clone(), "ord-1"),
            property: Some(PropertyId("world".to_owned())),
            marking_id: MarkingId("finance.sensitive".to_owned()),
        });
    assert!(eff_forbidden_marking.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_marking.normalize_for_hash(&cell))
            .is_err()
    );

    let mut eff_forbidden_outbox = LogicalEffectRecord::default();
    eff_forbidden_outbox
        .outbox_intents
        .push(LogicalOutboxIntent {
            intent_id: "lineage".to_owned(),
            target: QualifiedFactRef::local(order_ty, "ord-1"),
            connector_id: "connector.email".to_owned(),
            payload_digest: "0".repeat(64),
        });
    assert!(eff_forbidden_outbox.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_outbox.normalize_for_hash(&cell))
            .is_err()
    );

    let mut eff_forbidden_def = LogicalEffectRecord::default();
    eff_forbidden_def
        .definitions
        .push(LogicalDefinitionVersion {
            permanent_id: "world".to_owned(),
            kind: ArtifactKind::Entity,
            version: "1.0.0".to_owned(),
            definition_content_hash: "0".repeat(64),
            model_hash: "0".repeat(64),
        });
    assert!(eff_forbidden_def.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_def.normalize_for_hash(&cell))
            .is_err()
    );
    Ok(())
}

#[test]
fn rust_rejects_forbidden_keys_in_definitions_receipts_and_quantities()
-> Result<(), Box<dyn std::error::Error>> {
    let cell = CellId::parse("cell-guard-02")?;
    let order_ty = ObjectTypeName("retail.Order".to_owned());

    let bad_def_id = CanonicalDefinitionPreimage {
        kind: ArtifactKind::Entity,
        permanent_id: "world".to_owned(),
        semantic_ir: BTreeMap::new(),
    };
    assert!(bad_def_id.definition_content_hash().is_err());

    let mut nested_bad = BTreeMap::new();
    nested_bad.insert("ddlSql".to_owned(), RuntimeValue::String("bad".to_owned()));
    let mut bad_ir = BTreeMap::new();
    bad_ir.insert("meta".to_owned(), RuntimeValue::Object(nested_bad));
    let bad_def_ir = CanonicalDefinitionPreimage {
        kind: ArtifactKind::Entity,
        permanent_id: "def_01H_order".to_owned(),
        semantic_ir: bad_ir,
    };
    assert!(bad_def_ir.definition_content_hash().is_err());

    let mut eff_forbidden_qty = LogicalEffectRecord::default();
    eff_forbidden_qty
        .quantity_deltas
        .push(LogicalQuantityDelta {
            target: QualifiedFactRef::local(order_ty.clone(), "ord-1"),
            pool_id: "inventory.us_east".to_owned(),
            property: PropertyId("world".to_owned()),
            delta: Decimal::from(1_i64),
            unit: Some("each".to_owned()),
        });
    assert!(eff_forbidden_qty.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_qty.normalize_for_hash(&cell))
            .is_err()
    );

    let mut eff_forbidden_rcpt = LogicalEffectRecord::default();
    eff_forbidden_rcpt.receipts.push(LogicalReceiptRef {
        receipt_id: "world".to_owned(),
        receipt_digest: "0".repeat(64),
        action_id: "retail.approve_order".to_owned(),
    });
    assert!(eff_forbidden_rcpt.normalize_for_cell(&cell).is_err());
    assert!(
        LogicalStateSnapshot::empty()
            .apply_normalized_effect(&cell, &eff_forbidden_rcpt.normalize_for_hash(&cell))
            .is_err()
    );

    let bad_rcpt_env = ReceiptEnvelopeV2 {
        format: FORMAT_TAG.to_owned(),
        receipt_id: "world".to_owned(),
        cell_id: cell,
        epoch: 15,
        generation: 1,
        commit_seq: 1,
        commit_hash: "0".repeat(64),
        action_id: "retail.approve_order".to_owned(),
        subject: QualifiedFactRef::local(order_ty, "ord-1"),
        model_hash: "0".repeat(64),
        effect_digest: "0".repeat(64),
        change_id: None,
        intent_digest: None,
        authority_digest: None,
        trace_digest: None,
        recorded_at_utc: UtcTimestamp("2026-12-29T18:00:00Z".to_owned()),
    };
    assert!(bad_rcpt_env.core_digest().is_err());
    assert!(bad_rcpt_env.receipt_hash().is_err());
    Ok(())
}

#[test]
fn rust_validates_rfc3339_utc_timestamps() {
    for good in [
        "2026-12-29T18:00:00Z",
        "2024-02-29T23:59:59Z",
        "2000-02-29T00:00:00.1Z",
        "2026-12-29T18:00:00.123456789Z",
    ] {
        assert!(check_utc_timestamp(good).is_ok());
    }
    for bad in [
        "",
        "not-a-time",
        "2026-12-29T18:00:00Z\n",
        "2026-02-29T00:00:00Z",
        "1900-02-29T00:00:00Z",
        "2026-04-31T00:00:00Z",
        "0000-01-01T00:00:00Z",
        "2026-12-29T24:00:00Z",
        "2026-12-29T18:60:00Z",
        "2026-12-29T18:00:60Z",
        "2026-12-29T18:00:00+00:00",
        "2026-12-29T18:00:00.Z",
        "2026-12-29T18:00:00.1234567890Z",
    ] {
        assert!(check_utc_timestamp(bad).is_err());
    }
}

#[test]
fn rust_rejects_bad_timestamps_and_formats_on_records() -> Result<(), Box<dyn std::error::Error>> {
    let canonical: EpochV2Fixture = serde_json::from_str(CANONICAL_V15_JSON)?;
    let mut bad_hdr_fmt = canonical.header.clone();
    bad_hdr_fmt.format = "invalid".to_owned();
    assert!(bad_hdr_fmt.expected_genesis_hash().is_err());
    let mut bad_hdr_ts = canonical.header.clone();
    bad_hdr_ts.opened_at_utc = UtcTimestamp("2026-12-29T18:00:00Z\n".to_owned());
    assert!(bad_hdr_ts.expected_genesis_hash().is_err());

    let mut bad_commit_ts = canonical
        .commits
        .first()
        .ok_or("missing commit")?
        .envelope
        .clone();
    bad_commit_ts.recorded_at_utc = UtcTimestamp("not-a-time".to_owned());
    assert!(bad_commit_ts.commit_hash().is_err());

    let mut bad_rcpt = canonical
        .receipts
        .first()
        .ok_or("missing receipt")?
        .envelope
        .clone();
    bad_rcpt.format = "invalid".to_owned();
    assert!(bad_rcpt.core_digest().is_err());
    assert!(bad_rcpt.receipt_hash().is_err());

    let mut bad_mig = canonical
        .migrations
        .first()
        .ok_or("missing migration")?
        .record
        .clone();
    bad_mig.applied_at_utc = UtcTimestamp("2026-02-30T00:00:00Z".to_owned());
    assert!(bad_mig.commitment_hex().is_err());

    let multi: MultiEpochBundleFixture = serde_json::from_str(MULTI_EPOCH_JSON)?;
    let mut bad_tr = multi
        .transitions
        .first()
        .ok_or("missing transition")?
        .clone();
    bad_tr.format = "invalid".to_owned();
    assert!(bad_tr.commitment_hex().is_err());
    let mut bad_tr_ts = multi
        .transitions
        .first()
        .ok_or("missing transition")?
        .clone();
    bad_tr_ts.transitioned_at_utc = UtcTimestamp("2026-12-29T18:00:00Z\n".to_owned());
    assert!(bad_tr_ts.commitment_hex().is_err());

    let split: SplitBundleFixture = serde_json::from_str(SPLIT_DRILL_JSON)?;
    let mut bad_sp = split
        .split_forwardings
        .first()
        .ok_or("missing split")?
        .clone();
    bad_sp.format = "invalid".to_owned();
    assert!(bad_sp.commitment_hex().is_err());

    let cell = CellId::parse("cell-timer-01")?;
    let mut bad_timer_eff = LogicalEffectRecord::default();
    bad_timer_eff.timers.push(LogicalTimerEffect {
        op: LogicalTimerOp::Schedule,
        timer_id: "tmr-bad".to_owned(),
        target: QualifiedFactRef::local(ObjectTypeName("retail.Order".to_owned()), "ord-1"),
        due_at_utc: Some(UtcTimestamp("2026-12-29T18:00:00Z\n".to_owned())),
        action_id: "retail.expire_order".to_owned(),
    });
    assert!(bad_timer_eff.normalize_for_cell(&cell).is_err());
    Ok(())
}

#[test]
fn rust_rejects_invalid_fact_and_timer_op_shapes() -> Result<(), Box<dyn std::error::Error>> {
    let cell = CellId::parse("cell-shape-01")?;
    let target = QualifiedFactRef::local(ObjectTypeName("retail.Order".to_owned()), "ord-1");

    let mut null_due_timer = LogicalEffectRecord::default();
    null_due_timer.timers.push(LogicalTimerEffect {
        op: LogicalTimerOp::Schedule,
        timer_id: "tmr-null".to_owned(),
        target: target.clone(),
        due_at_utc: None,
        action_id: "retail.expire_order".to_owned(),
    });
    assert!(null_due_timer.commitment_hex(&cell).is_err());

    let invalid_facts = [
        LogicalFactMutation {
            op: LogicalFactOp::Create,
            target: target.clone(),
            property: None,
            value: None,
            values: None,
            lifecycle: None,
            transition: None,
        },
        LogicalFactMutation {
            op: LogicalFactOp::Set,
            target: target.clone(),
            property: Some(PropertyId("status".to_owned())),
            value: Some(RuntimeValue::Null),
            values: None,
            lifecycle: None,
            transition: None,
        },
        LogicalFactMutation {
            op: LogicalFactOp::Set,
            target: target.clone(),
            property: Some(PropertyId(String::new())),
            value: Some(RuntimeValue::String("open".to_owned())),
            values: None,
            lifecycle: None,
            transition: None,
        },
        LogicalFactMutation {
            op: LogicalFactOp::Transition,
            target: target.clone(),
            property: None,
            value: None,
            values: None,
            lifecycle: Some(PropertyId(String::new())),
            transition: Some(TransitionId("approve".to_owned())),
        },
        LogicalFactMutation {
            op: LogicalFactOp::Transition,
            target,
            property: None,
            value: None,
            values: None,
            lifecycle: Some(PropertyId("status".to_owned())),
            transition: Some(TransitionId(String::new())),
        },
    ];
    for fact in invalid_facts {
        let mut eff = LogicalEffectRecord::default();
        eff.facts.push(fact);
        assert!(eff.commitment_hex(&cell).is_err());
    }
    Ok(())
}
