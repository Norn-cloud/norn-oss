//! Layer 1C Tier 4 statutory close, host approval registry separation,
//! duplicate FX table refusal, refusal/replay cut-context binding, and
//! untrusted `issue_reporting_slice` negative tests for
//! [`super::layer1_operating_group`].

use norn_cell::export::ExportRecord;
use norn_ir::Decimal;
use serde_json::json;

use super::cuts::{TwoBookFixture, cell_id_for_entity};
use super::env::{DEFAULT_CLOCK_MS, EntityCell, Outcome};
use super::layer1_operating_group::{
    assert_transfers_refused, ccy_rev, eval_side_by_side, eval_two_book_report,
};
use super::operating_group::{
    EntityReportingSlice, FxRateEntry, FxRefusalCode, InterEntityTransfer,
    OPERATING_GROUP_REVENUE_QUESTION, OperatingGroupRefusal, OperatingGroupTier, SliceRefusalCode,
    StatutoryApprovalRegistry, StatutoryCloseApproval, StatutoryRefusalCode, TransferLegEvidence,
    TransferRefusalCode, compute_elimination_journal_pin, evaluate_operating_group_tier,
    slice_from_cut_snapshot, transfer_leg_key, transfer_lot_id, transfer_sale_id,
    validate_fx_table,
};
use super::prng::{SECONDARY_SEED, scaled};

pub(super) fn assert_statutory_refused(
    label: &str,
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    close_inputs: (&str, &[FxRateEntry], &[InterEntityTransfer]),
    close_auth: (
        Option<&StatutoryCloseApproval>,
        Option<&StatutoryApprovalRegistry>,
    ),
    expected_code: StatutoryRefusalCode,
) -> Result<(), String> {
    let (reporting_currency, fx_table, matched) = close_inputs;
    let (approval, trusted_registry) = close_auth;
    let outcome = evaluate_operating_group_tier(
        OperatingGroupTier::StatutoryConsolidated,
        cells,
        slices,
        Some(reporting_currency),
        fx_table,
        matched,
        approval,
        trusted_registry,
    );
    match outcome {
        Err(OperatingGroupRefusal::MissingStatutoryApproval { code, .. })
            if code == expected_code =>
        {
            Ok(())
        }
        other => Err(format!(
            "{label}: expected MissingStatutoryApproval({expected_code:?}), got {other:?}"
        )),
    }
}

pub(super) fn verify_tier_four(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    matched: &[InterEntityTransfer],
) -> Result<(), String> {
    let mut registry = StatutoryApprovalRegistry::new();
    let egp = ("EGP", fx_table, matched);
    assert_statutory_refused(
        "absent approval",
        cells,
        slices,
        egp,
        (None, Some(&registry)),
        StatutoryRefusalCode::ApprovalAbsent,
    )?;
    let bogus = StatutoryCloseApproval {
        period_week: "2026-08-31".to_owned(),
        auditor_principal: "cpa:salma".to_owned(),
        elimination_journal_pin: "elim:fabricated-string".to_owned(),
        approved_at: "2026-09-07T09:00:00Z".to_owned(),
    };
    assert_statutory_refused(
        "fabricated pin",
        cells,
        slices,
        egp,
        (Some(&bogus), Some(&registry)),
        StatutoryRefusalCode::JournalPinMismatch,
    )?;
    assert_untrusted_registry_and_unissued_refused(cells, slices, fx_table, matched, &registry)?;
    assert_duplicate_and_invalid_fx_refused(cells, slices, fx_table, matched, &mut registry)?;
    let approval = registry
        .issue_approval(
            ("2026-08-31", "cpa:salma", "2026-09-07T09:00:00Z"),
            "EGP",
            fx_table,
            slices,
            matched,
        )
        .map_err(|e| format!("issue statutory approval: {e:?}"))?;
    assert_statutory_refused(
        "absent host registry with valid approval",
        cells,
        slices,
        egp,
        (Some(&approval), None),
        StatutoryRefusalCode::ApprovalNotIssued,
    )?;
    assert_tier_four_post_issuance_refusals(cells, slices, fx_table, matched, &mut registry)?;
    let statutory_proj = evaluate_operating_group_tier(
        OperatingGroupTier::StatutoryConsolidated,
        cells,
        slices,
        Some("EGP"),
        fx_table,
        matched,
        Some(&approval),
        Some(&registry),
    )
    .map_err(|e| format!("tier 4 failed: {e:?}"))?;
    if !statutory_proj.is_consolidated_financial_statement
        || statutory_proj
            .net_group_revenue
            .as_ref()
            .map(Decimal::canonical)
            .as_deref()
            != Some("42000")
    {
        return Err(format!("unexpected tier 4 projection: {statutory_proj:?}"));
    }
    Ok(())
}

/// Regression tests (Major 3): both an unissued caller-constructed approval
/// carrying a valid recomputed digest AND a valid approval minted by a separate
/// caller-constructed `StatutoryApprovalRegistry` MUST refuse against the host
/// registry with `ApprovalNotIssued`.
fn assert_untrusted_registry_and_unissued_refused(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    matched: &[InterEntityTransfer],
    host_registry: &StatutoryApprovalRegistry,
) -> Result<(), String> {
    let egp = ("EGP", fx_table, matched);
    let recomputed_pin =
        compute_elimination_journal_pin("2026-08-31", "EGP", fx_table, slices, matched)
            .map_err(|e| format!("compute elimination pin: {e:?}"))?;
    let unissued = StatutoryCloseApproval {
        period_week: "2026-08-31".to_owned(),
        auditor_principal: "cpa:unregistered".to_owned(),
        elimination_journal_pin: recomputed_pin,
        approved_at: "2026-09-07T09:00:00Z".to_owned(),
    };
    assert_statutory_refused(
        "unissued valid-digest approval",
        cells,
        slices,
        egp,
        (Some(&unissued), Some(host_registry)),
        StatutoryRefusalCode::ApprovalNotIssued,
    )?;

    let mut caller_registry = StatutoryApprovalRegistry::new();
    let foreign_approval = caller_registry
        .issue_approval(
            (
                "2026-08-31",
                "cpa:rogue-self-minted",
                "2026-09-07T09:00:00Z",
            ),
            "EGP",
            fx_table,
            slices,
            matched,
        )
        .map_err(|e| format!("caller registry issue_approval: {e:?}"))?;
    assert_statutory_refused(
        "separate caller-constructed registry approval",
        cells,
        slices,
        egp,
        (Some(&foreign_approval), Some(host_registry)),
        StatutoryRefusalCode::ApprovalNotIssued,
    )
}

fn assert_fx_refused<T: std::fmt::Debug>(
    label: &str,
    outcome: &Result<T, OperatingGroupRefusal>,
    expected_from: &str,
    expected_to: &str,
    expected_code: FxRefusalCode,
) -> Result<(), String> {
    if matches!(
        outcome,
        Err(OperatingGroupRefusal::InvalidFxTable {
            from_currency,
            to_currency,
            code,
            ..
        }) if from_currency == expected_from
            && to_currency == expected_to
            && *code == expected_code
    ) {
        return Ok(());
    }
    Err(format!(
        "{label}: expected InvalidFxTable({expected_from}, {expected_to}, {expected_code:?}), got {outcome:?}"
    ))
}

/// Regression test (Major 4): duplicate/ambiguous `(from_currency, to_currency)`
/// pairs (two distinct valid rates for the same pair) and non-positive rates
/// MUST refuse before FX conversion, journal pin computation, and approval
/// issuance.
fn assert_duplicate_and_invalid_fx_refused(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    matched: &[InterEntityTransfer],
    registry: &mut StatutoryApprovalRegistry,
) -> Result<(), String> {
    let base_fx = fx_table.first().cloned().ok_or("missing fx entry")?;
    let duplicate_fx = [
        base_fx.clone(),
        FxRateEntry {
            rate_scaled: scaled(51),
            rate_table_pin: "fx:cbe-2026-09-06-ambiguous".to_owned(),
            ..base_fx.clone()
        },
    ];
    assert_fx_refused(
        "validate_fx_table duplicate pair",
        &validate_fx_table(&duplicate_fx),
        "USD",
        "EGP",
        FxRefusalCode::DuplicatePair,
    )?;
    let fx_conv_outcome = evaluate_operating_group_tier(
        OperatingGroupTier::FxTranslated,
        cells,
        slices,
        Some("EGP"),
        &duplicate_fx,
        &[],
        None,
        None,
    );
    assert_fx_refused(
        "duplicate FX conversion",
        &fx_conv_outcome,
        "USD",
        "EGP",
        FxRefusalCode::DuplicatePair,
    )?;
    let pin_outcome =
        compute_elimination_journal_pin("2026-08-31", "EGP", &duplicate_fx, slices, matched);
    assert_fx_refused(
        "duplicate FX journal pin",
        &pin_outcome,
        "USD",
        "EGP",
        FxRefusalCode::DuplicatePair,
    )?;
    let issue_outcome = registry.issue_approval(
        ("2026-08-31", "cpa:salma", "2026-09-07T09:00:00Z"),
        "EGP",
        &duplicate_fx,
        slices,
        matched,
    );
    assert_fx_refused(
        "duplicate FX issue_approval",
        &issue_outcome,
        "USD",
        "EGP",
        FxRefusalCode::DuplicatePair,
    )?;
    let non_pos_fx = [FxRateEntry {
        rate_scaled: 0,
        ..base_fx
    }];
    let non_pos_outcome = evaluate_operating_group_tier(
        OperatingGroupTier::FxTranslated,
        cells,
        slices,
        Some("EGP"),
        &non_pos_fx,
        &[],
        None,
        None,
    );
    assert_fx_refused(
        "non-positive FX conversion",
        &non_pos_outcome,
        "USD",
        "EGP",
        FxRefusalCode::NonPositiveRate,
    )
}

/// Regression tests (post-issuance FX shift + Should 6 isolated `reportingCurrency`
/// change reusing the exact same bidirectional FX table).
fn assert_tier_four_post_issuance_refusals(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    matched: &[InterEntityTransfer],
    registry: &mut StatutoryApprovalRegistry,
) -> Result<(), String> {
    let base_fx = fx_table.first().cloned().ok_or("missing fx entry")?;
    let mut spot_xfer = matched.first().cloned().ok_or("missing matched transfer")?;
    spot_xfer.settlement_fx_rate = Some(base_fx.clone());
    let spot_matched = [spot_xfer];
    let spot_approval = registry
        .issue_approval(
            ("2026-08-31", "cpa:salma", "2026-09-07T09:00:00Z"),
            "EGP",
            fx_table,
            slices,
            &spot_matched,
        )
        .map_err(|e| format!("issue spot approval: {e:?}"))?;
    let shifted_fx = [FxRateEntry {
        rate_scaled: scaled(49),
        ..base_fx.clone()
    }];
    assert_statutory_refused(
        "changed reporting FX",
        cells,
        slices,
        ("EGP", &shifted_fx, &spot_matched),
        (Some(&spot_approval), Some(registry)),
        StatutoryRefusalCode::JournalPinMismatch,
    )?;

    // Should 6: issue with a bidirectional FX table (EGP->USD and USD->EGP) at
    // reporting_currency = "USD", confirm it succeeds for "USD", then reuse
    // that EXACT same FX table changing ONLY reporting_currency to "EGP".
    let bidir_fx = [
        base_fx,
        FxRateEntry {
            from_currency: "EGP".to_owned(),
            to_currency: "USD".to_owned(),
            rate_scaled: 20_000,
            as_of: "2026-09-06T23:59:59Z".to_owned(),
            rate_table_pin: "fx:cbe-2026-09-06-inv".to_owned(),
        },
    ];
    let usd_approval = registry
        .issue_approval(
            ("2026-08-31", "cpa:salma", "2026-09-07T09:00:00Z"),
            "USD",
            &bidir_fx,
            slices,
            matched,
        )
        .map_err(|e| format!("issue bidirectional USD approval: {e:?}"))?;
    let usd_proj = evaluate_operating_group_tier(
        OperatingGroupTier::StatutoryConsolidated,
        cells,
        slices,
        Some("USD"),
        &bidir_fx,
        matched,
        Some(&usd_approval),
        Some(registry),
    )
    .map_err(|e| format!("bidirectional USD statutory projection failed: {e:?}"))?;
    if usd_proj
        .net_group_revenue
        .as_ref()
        .map(Decimal::canonical)
        .as_deref()
        != Some("840")
    {
        return Err(format!(
            "unexpected bidirectional USD statutory projection: {usd_proj:?}"
        ));
    }
    assert_statutory_refused(
        "isolated reportingCurrency change USD->EGP with identical FX table",
        cells,
        slices,
        ("EGP", &bidir_fx, matched),
        (Some(&usd_approval), Some(registry)),
        StatutoryRefusalCode::JournalPinMismatch,
    )
}

/// Regression tests (Major 1 + Major 5):
/// - `issue_reporting_slice` refuses a genuine snapshot whose `now_ms` has been
///   mutated, and never enrolls caller-supplied context into `cut_history`.
/// - A cut issued right after a refused action (on `sole_egp_book`) or replayed
///   action (on `partner_usd_book`) advances `now_ms` without advancing
///   `head.commits`, yet remains verifiable after subsequent live commits.
/// - A Tier 4 approval issued for the pre-refusal cut is REFUSED for the
///   post-refusal cut at the exact same revision (`JournalPinMismatch`).
pub(super) fn verify_historical_cut_after_refusal_and_replay(
    fixture: &mut TwoBookFixture,
    fx_table: &[FxRateEntry],
    matched: &[InterEntityTransfer],
) -> Result<(), String> {
    let mut registry = StatutoryApprovalRegistry::new();
    let pre_slices = capture_verified_slices(fixture)?;
    let pre_approval = registry
        .issue_approval(
            ("2026-08-31", "cpa:salma", "2026-09-07T09:00:00Z"),
            "EGP",
            fx_table,
            &pre_slices,
            matched,
        )
        .map_err(|e| format!("issue pre-refusal statutory approval: {e:?}"))?;
    {
        let books = [&fixture.sole_egp_book, &fixture.partner_usd_book];
        evaluate_operating_group_tier(
            OperatingGroupTier::StatutoryConsolidated,
            &books,
            &pre_slices,
            Some("EGP"),
            fx_table,
            matched,
            Some(&pre_approval),
            Some(&registry),
        )
        .map_err(|e| format!("pre-refusal Tier 4 approval must succeed: {e:?}"))?;
    }

    let rev_before_refusal = fixture.sole_egp_book.head()?.commits;
    let clock_before_refusal = fixture.sole_egp_book.now().as_millis();
    trigger_refusal_and_replay_at_same_revisions(fixture, rev_before_refusal)?;

    let post_refusal_slices = capture_slices_and_verify_mutated_snapshot_refused(fixture)?;
    let pre_egp = pre_slices.first().ok_or("missing pre-refusal EGP slice")?;
    let pre_usd = pre_slices.get(1).ok_or("missing pre-refusal USD slice")?;
    let post_egp = post_refusal_slices
        .first()
        .ok_or("missing post-refusal EGP slice")?;
    let post_usd = post_refusal_slices
        .get(1)
        .ok_or("missing post-refusal USD slice")?;
    if post_egp.revenue_answer.context.now_ms <= clock_before_refusal
        || post_egp.read_token.context.frontier.revision
            != pre_egp.read_token.context.frontier.revision
        || post_usd.read_token.context.frontier.revision
            != pre_usd.read_token.context.frontier.revision
    {
        return Err(
            "refusal/replay must advance cut QueryContext now_ms while keeping same cut revisions"
                .to_owned(),
        );
    }

    // Major 5: pre-refusal approval MUST refuse for post-refusal cut at same revision.
    {
        let books = [&fixture.sole_egp_book, &fixture.partner_usd_book];
        assert_statutory_refused(
            "pre-refusal approval reused on post-refusal cut at same revision",
            &books,
            &post_refusal_slices,
            ("EGP", fx_table, matched),
            (Some(&pre_approval), Some(&registry)),
            StatutoryRefusalCode::JournalPinMismatch,
        )?;
    }

    fixture
        .sole_egp_book
        .register_sku("SKU-POST-REFUSAL-LIVE", "dry_goods", "each")?;
    fixture
        .partner_usd_book
        .register_sku("SKU-POST-REPLAY-LIVE", "dry_goods", "each")?;
    let cells = [&fixture.sole_egp_book, &fixture.partner_usd_book];
    let proj = eval_side_by_side(&cells, &post_refusal_slices)
        .map_err(|e| format!("historical cut after refusal/replay MUST verify: {e:?}"))?;
    if ccy_rev(&proj, "EGP").as_deref() != Some("3500")
        || ccy_rev(&proj, "USD").as_deref() != Some("1000")
    {
        return Err(format!(
            "unexpected post-refusal historical projection: {proj:?}"
        ));
    }
    Ok(())
}

fn capture_verified_slices(fixture: &TwoBookFixture) -> Result<Vec<EntityReportingSlice>, String> {
    let books = [&fixture.sole_egp_book, &fixture.partner_usd_book];
    let report = eval_two_book_report(&books)?;
    let egp_snap = report.cells.first().ok_or("missing EGP snapshot")?;
    let usd_snap = report.cells.get(1).ok_or("missing USD snapshot")?;
    Ok(vec![
        fixture.sole_egp_book.issue_reporting_slice(
            egp_snap,
            OPERATING_GROUP_REVENUE_QUESTION,
            None,
        )?,
        fixture.partner_usd_book.issue_reporting_slice(
            usd_snap,
            OPERATING_GROUP_REVENUE_QUESTION,
            None,
        )?,
    ])
}

/// Evaluate post-refusal report, assert Major 1 fail-closed refusal when
/// `now_ms` is mutated on a genuine snapshot and passed directly to
/// `issue_reporting_slice` (verifying `cut_history` is never polluted), then
/// return the genuine issued slices.
fn capture_slices_and_verify_mutated_snapshot_refused(
    fixture: &TwoBookFixture,
) -> Result<Vec<EntityReportingSlice>, String> {
    let books = [&fixture.sole_egp_book, &fixture.partner_usd_book];
    let report = eval_two_book_report(&books)?;
    let egp_snap = report.cells.first().ok_or("missing EGP snapshot")?;
    let usd_snap = report.cells.get(1).ok_or("missing USD snapshot")?;

    let mut mutated_snap = egp_snap.clone();
    if let Some(answers) = mutated_snap.answers.as_mut()
        && let Some(ans) = answers.get_mut(OPERATING_GROUP_REVENUE_QUESTION)
    {
        ans.context.now_ms = ans.context.now_ms.saturating_sub(1);
    } else {
        return Err("missing EGP revenue answer on genuine snapshot".to_owned());
    }
    if fixture
        .sole_egp_book
        .issue_reporting_slice(&mutated_snap, OPERATING_GROUP_REVENUE_QUESTION, None)
        .is_ok()
    {
        return Err(
            "issue_reporting_slice MUST refuse a snapshot with mutated now_ms fail-closed"
                .to_owned(),
        );
    }
    // Confirm the refused mutated snapshot was NOT enrolled into cut_history.
    let forged_slice = slice_from_cut_snapshot(
        "LE-EGP",
        "EGP",
        &mutated_snap,
        OPERATING_GROUP_REVENUE_QUESTION,
    )?;
    let valid_usd_slice = fixture.partner_usd_book.issue_reporting_slice(
        usd_snap,
        OPERATING_GROUP_REVENUE_QUESTION,
        None,
    )?;
    let forged_outcome = eval_side_by_side(&books, &[forged_slice, valid_usd_slice.clone()]);
    if !matches!(
        &forged_outcome,
        Err(OperatingGroupRefusal::InvalidCellCutPin {
            entity_id,
            code: SliceRefusalCode::UntrustedHistoricalContext,
            ..
        }) if entity_id == "LE-EGP"
    ) {
        return Err(format!(
            "mutated snapshot must remain untrusted after issue_reporting_slice refusal, got {forged_outcome:?}"
        ));
    }

    let valid_egp_slice = fixture.sole_egp_book.issue_reporting_slice(
        egp_snap,
        OPERATING_GROUP_REVENUE_QUESTION,
        None,
    )?;
    Ok(vec![valid_egp_slice, valid_usd_slice])
}

fn trigger_refusal_and_replay_at_same_revisions(
    fixture: &mut TwoBookFixture,
    rev_before_refusal: u64,
) -> Result<(), String> {
    let refused = fixture.sole_egp_book.refused(
        "supply.sku.register",
        "eng:dina",
        json!({"sku_id": "SKU-DRESS", "category": "apparel", "unit_of_measure": "each", "shelf_life_days": 365}),
    )?;
    if refused.0.is_empty() || fixture.sole_egp_book.head()?.commits != rev_before_refusal {
        return Err("duplicate SKU register must refuse without advancing head".to_owned());
    }
    let rev_before_replay = fixture.partner_usd_book.head()?.commits;
    let replay_outcome = fixture.partner_usd_book.act_keyed(
        "supply.pos_sale.record",
        "clerk:hana",
        json!({
            "sale_id": transfer_sale_id("IE-OUT-OF-WINDOW"), "store_id": "ST-USD-1",
            "sku_id": "SKU-RING", "sold_qty": "2", "unit": "each", "net_revenue": "200",
            "applied_unit_cost": "80", "cost_status": "costed", "costed_ref": "COST-1",
            "currency": "USD", "sold_at": "2026-11-02T12:00:00Z",
        }),
        &transfer_leg_key("IE-OUT-OF-WINDOW", "seller"),
    )?;
    if replay_outcome != Outcome::Replayed
        || fixture.partner_usd_book.head()?.commits != rev_before_replay
    {
        return Err(format!(
            "expected Replayed at rev {rev_before_replay}, got {replay_outcome:?}"
        ));
    }
    Ok(())
}

/// Regression test: in Tier 3 (`InterEntityNetted`), every supplied
/// `settlement_fx_rate` MUST be validated BEFORE the same-currency short-circuit
/// so a malformed (non-positive or currency-pair-mismatched) settlement rate
/// cannot slip past Tier 3 on otherwise valid same-currency legs.
pub(super) fn verify_same_currency_malformed_settlement_fx_refused() -> Result<(), String> {
    let (seller_book, buyer_book, base_xfer) = seed_same_currency_egp_pair()?;
    let books = [&seller_book, &buyer_book];
    let report = eval_two_book_report(&books)?;
    let seller_snap = report.cells.first().ok_or("missing same-ccy seller snap")?;
    let buyer_snap = report.cells.get(1).ok_or("missing same-ccy buyer snap")?;
    let slices = vec![
        seller_book.issue_reporting_slice(seller_snap, OPERATING_GROUP_REVENUE_QUESTION, None)?,
        buyer_book.issue_reporting_slice(buyer_snap, OPERATING_GROUP_REVENUE_QUESTION, None)?,
    ];

    let valid_proj = evaluate_operating_group_tier(
        OperatingGroupTier::InterEntityNetted,
        &books,
        &slices,
        Some("EGP"),
        &[],
        std::slice::from_ref(&base_xfer),
        None,
        None,
    )
    .map_err(|e| format!("valid same-currency Tier 3 baseline must succeed: {e:?}"))?;
    if valid_proj
        .net_group_revenue
        .as_ref()
        .map(Decimal::canonical)
        .as_deref()
        != Some("2000")
    {
        return Err(format!(
            "unexpected same-currency Tier 3 net revenue: {valid_proj:?}"
        ));
    }
    assert_same_currency_settlement_fx_refusals(&books, &slices, base_xfer)
}

fn assert_same_currency_settlement_fx_refusals(
    books: &[&EntityCell],
    slices: &[EntityReportingSlice],
    base_xfer: InterEntityTransfer,
) -> Result<(), String> {
    let non_pos_xfer = InterEntityTransfer {
        settlement_fx_rate: Some(FxRateEntry {
            from_currency: "EGP".to_owned(),
            to_currency: "EGP".to_owned(),
            rate_scaled: 0,
            as_of: "2026-09-02T12:30:00Z".to_owned(),
            rate_table_pin: "fx:same-ccy-zero".to_owned(),
        }),
        ..base_xfer.clone()
    };
    let non_pos_outcome = evaluate_operating_group_tier(
        OperatingGroupTier::InterEntityNetted,
        books,
        slices,
        Some("EGP"),
        &[],
        &[non_pos_xfer],
        None,
        None,
    );
    assert_fx_refused(
        "same-currency non-positive settlement_fx_rate",
        &non_pos_outcome,
        "EGP",
        "EGP",
        FxRefusalCode::NonPositiveRate,
    )?;

    let mismatched_pair_xfer = InterEntityTransfer {
        settlement_fx_rate: Some(FxRateEntry {
            from_currency: "USD".to_owned(),
            to_currency: "EGP".to_owned(),
            rate_scaled: scaled(50),
            as_of: "2026-09-02T12:30:00Z".to_owned(),
            rate_table_pin: "fx:same-ccy-wrong-pair".to_owned(),
        }),
        ..base_xfer.clone()
    };
    assert_transfers_refused(
        "same-currency mismatched settlement_fx_rate pair",
        books,
        slices,
        &[],
        &[mismatched_pair_xfer],
        "IE-SAME-CCY-1",
        TransferRefusalCode::CurrencyMismatch,
    )?;

    let non_unit_xfer = InterEntityTransfer {
        settlement_fx_rate: Some(FxRateEntry {
            from_currency: "EGP".to_owned(),
            to_currency: "EGP".to_owned(),
            rate_scaled: scaled(2),
            as_of: "2026-09-02T12:30:00Z".to_owned(),
            rate_table_pin: "fx:same-ccy-non-unit".to_owned(),
        }),
        ..base_xfer
    };
    assert_transfers_refused(
        "same-currency non-unit settlement_fx_rate",
        books,
        slices,
        &[],
        &[non_unit_xfer],
        "IE-SAME-CCY-1",
        TransferRefusalCode::AsymmetricBilateralAmounts,
    )
}

fn seed_same_currency_egp_pair() -> Result<(EntityCell, EntityCell, InterEntityTransfer), String> {
    let (seller_book, seller_export) = seed_same_currency_egp_seller()?;
    let (buyer_book, buyer_export) = seed_same_currency_egp_buyer()?;
    let base_xfer = InterEntityTransfer {
        transfer_id: "IE-SAME-CCY-1".to_owned(),
        seller_entity_id: "LE-EGP-SELLER".to_owned(),
        buyer_entity_id: "LE-EGP-BUYER".to_owned(),
        currency: "EGP".to_owned(),
        settlement_fx_rate: None,
        seller_leg: Some(TransferLegEvidence {
            export_record: seller_export,
            object_type: "supply.PosSale".to_owned(),
            object_id: transfer_sale_id("IE-SAME-CCY-1"),
        }),
        buyer_leg: Some(TransferLegEvidence {
            export_record: buyer_export,
            object_type: "supply.StockLot".to_owned(),
            object_id: transfer_lot_id("IE-SAME-CCY-1"),
        }),
    };
    Ok((seller_book, buyer_book, base_xfer))
}

fn seed_same_currency_egp_seller() -> Result<(EntityCell, ExportRecord), String> {
    let mut seller = EntityCell::open(
        &cell_id_for_entity(SECONDARY_SEED, 31),
        "LE-EGP-SELLER",
        "EGP",
        "org_same_ccy_seller",
        "prod",
        DEFAULT_CLOCK_MS,
    )?;
    seller.register_book("Cameo Same-CCY Seller", "corporation")?;
    seller.register_sku("SKU-LINEN", "dry_goods", "each")?;
    seller.register_store(
        "ST-SAME-A",
        "ST-SAME-A",
        "CUST-CEN",
        "mall_store",
        Some("MALL-CEN"),
    )?;
    seller.record_unit_cost(
        "SKU-LINEN",
        "COST-1",
        "SUP-1",
        "100",
        "2026-07-01T00:00:00Z",
    )?;
    seller.record_costed_lot(
        "LOT-SAME-A-BASE",
        "ST-SAME-A",
        "SKU-LINEN",
        "CUST-CEN",
        "20",
        "each",
        "100",
        "2026-08-10T09:00:00Z",
    )?;
    seller.record_costed_sale_keyed(
        &transfer_sale_id("IE-SAME-CCY-1"),
        "ST-SAME-A",
        "SKU-LINEN",
        "2",
        "each",
        "1000",
        "100",
        "COST-1",
        "2026-09-02T12:30:00Z",
        &transfer_leg_key("IE-SAME-CCY-1", "seller"),
    )?;
    let seller_export = seller.export_main_record(seller.head()?.commits)?;
    seller.ingest_baseline_feeds(
        "ST-SAME-A",
        "SKU-LINEN",
        "100",
        "2026-09-02T12:00:00Z",
        "same-a",
    )?;
    seller.refresh_watermarks();
    Ok((seller, seller_export))
}

fn seed_same_currency_egp_buyer() -> Result<(EntityCell, ExportRecord), String> {
    let mut buyer = EntityCell::open(
        &cell_id_for_entity(SECONDARY_SEED, 32),
        "LE-EGP-BUYER",
        "EGP",
        "org_same_ccy_buyer",
        "prod",
        DEFAULT_CLOCK_MS,
    )?;
    buyer.register_book("Cameo Same-CCY Buyer", "corporation")?;
    buyer.register_sku("SKU-LINEN", "dry_goods", "each")?;
    buyer.register_store(
        "ST-SAME-B",
        "ST-SAME-B",
        "CUST-CEN",
        "mall_store",
        Some("MALL-CEN"),
    )?;
    buyer.record_unit_cost(
        "SKU-LINEN",
        "COST-1",
        "SUP-1",
        "100",
        "2026-07-01T00:00:00Z",
    )?;
    buyer.record_costed_lot(
        "LOT-SAME-B-BASE",
        "ST-SAME-B",
        "SKU-LINEN",
        "CUST-CEN",
        "20",
        "each",
        "100",
        "2026-08-10T09:00:00Z",
    )?;
    buyer.record_costed_sale(
        "SALE-SAME-B-EXT",
        "ST-SAME-B",
        "SKU-LINEN",
        "4",
        "each",
        "2000",
        "100",
        "COST-1",
        "2026-09-02T12:00:00Z",
    )?;
    buyer.record_costed_lot_keyed(
        &transfer_lot_id("IE-SAME-CCY-1"),
        "ST-SAME-B",
        "SKU-LINEN",
        "CUST-CEN",
        "2",
        "each",
        "500",
        "2026-09-02T13:00:00Z",
        &transfer_leg_key("IE-SAME-CCY-1", "buyer"),
    )?;
    let buyer_export = buyer.export_main_record(buyer.head()?.commits)?;
    buyer.ingest_baseline_feeds(
        "ST-SAME-B",
        "SKU-LINEN",
        "100",
        "2026-09-02T12:00:00Z",
        "same-b",
    )?;
    buyer.refresh_watermarks();
    Ok((buyer, buyer_export))
}
