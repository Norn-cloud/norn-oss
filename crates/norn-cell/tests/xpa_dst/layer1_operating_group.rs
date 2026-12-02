//! Layer 1C — Single-book & multi-entity isolation (`READ-LOCAL-1`), read-only
//! combined management views, and fail-closed 4-tier `OperatingGroup` ladder
//! verification with full negative-case coverage (gross-margin refusal, altered
//! row lineage refusal, historical-cut `query_pin` verification, out-of-window
//! seller leg refusal, exact refusal reasons, and different-`transfer_id`
//! per-leg replay/reuse refusal).

use norn_cell::CellError;
use norn_cell::combined_view::{CellCutSnapshot, CombinedViewKind};
use norn_cell::export::ExportRecord;
use norn_ir::Decimal;

use super::cuts::{
    TwoBookFixture, dst_coverage_spec, evaluate_multi_cell_report, seed_two_book_cells,
};
use super::env::{EntityCell, FeedRow, POS_FEED_ID};
use super::layer1_operating_group_statutory::{
    verify_historical_cut_after_refusal_and_replay,
    verify_same_currency_malformed_settlement_fx_refused, verify_tier_four,
};
use super::operating_group::{
    DuplicateSliceCode, EntityReportingSlice, FxRateEntry, InterEntityTransfer,
    OPERATING_GROUP_REVENUE_QUESTION, OperatingGroupRefusal, OperatingGroupTier, SliceRefusalCode,
    TransferLegEvidence, TransferRefusalCode, evaluate_operating_group_tier,
    slice_from_cut_snapshot, transfer_leg_key, transfer_lot_id, transfer_sale_id,
};
use super::prng::scaled;
use serde_json::json;

struct OutOfWindowTransferExports {
    seller_export: ExportRecord,
    buyer_export: ExportRecord,
}

pub(super) fn eval_two_book_report(
    books: &[&EntityCell],
) -> Result<norn_cell::combined_view::CombinedViewReport, String> {
    evaluate_multi_cell_report(books, &dst_coverage_spec(), |idx, _, plan, ctx| {
        let current = books
            .get(idx)
            .ok_or_else(|| CellError::Engine("missing cell".to_owned()))?;
        current
            .cell()
            .map_err(CellError::Engine)?
            .store()
            .evaluate_question(plan, ctx, |_| Ok(true))
    })
}

pub(super) fn eval_side_by_side(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
) -> Result<super::operating_group::OperatingGroupProjection, OperatingGroupRefusal> {
    evaluate_operating_group_tier(
        OperatingGroupTier::SideBySide,
        cells,
        slices,
        None,
        &[],
        &[],
        None,
        None,
    )
}

pub(super) fn ccy_rev(
    proj: &super::operating_group::OperatingGroupProjection,
    ccy: &str,
) -> Option<String> {
    proj.per_currency_revenue.get(ccy).map(Decimal::canonical)
}

/// Layer 1C: Verify single-book-per-cell isolation (`READ-LOCAL-1`), read-only
/// combined management views, and the fail-closed 4-tier `OperatingGroup`
/// projection ladder bound to real cell cuts and leg-bound verified `main`
/// export records.
///
/// # Errors
/// Returns an error if any isolation, authentication, or ladder refusal rule fails.
pub fn verify_single_book_and_operating_group_ladder() -> Result<(), String> {
    let mut fixture = seed_two_book_cells()?;
    let oow_exports = seed_out_of_window_transfer(&mut fixture)?;
    let entity_books = [&fixture.sole_egp_book, &fixture.partner_usd_book];
    let report = eval_two_book_report(&entity_books)?;
    if report.view_kind != CombinedViewKind::CombinedManagementView
        || report.is_consolidated_financial_statement
        || !report.read_only
    {
        return Err("combined management view violated read-only/non-consolidated rule".to_owned());
    }

    let sole_snapshot = report.cells.first().ok_or("missing EGP snapshot")?;
    let partner_snapshot = report.cells.get(1).ok_or("missing USD snapshot")?;
    let slices = vec![
        slice_from_cut_snapshot(
            "LE-EGP",
            "EGP",
            sole_snapshot,
            OPERATING_GROUP_REVENUE_QUESTION,
        )?,
        slice_from_cut_snapshot(
            "LE-USD",
            "USD",
            partner_snapshot,
            OPERATING_GROUP_REVENUE_QUESTION,
        )?,
    ];
    let (fx_table, matched) = verify_four_tier_ladder(
        &entity_books,
        &slices,
        sole_snapshot,
        &fixture,
        &oow_exports,
    )?;
    verify_historical_cut_query_pin_enforcement(&mut fixture, &slices)?;
    verify_historical_cut_after_refusal_and_replay(&mut fixture, &fx_table, &matched)?;
    verify_same_currency_malformed_settlement_fx_refused()
}

/// Commit a genuinely correlated bilateral transfer (`IE-OUT-OF-WINDOW`) with
/// timestamps AFTER `retail.questions.json`'s `2026-10-26T00:00:00Z` window end
/// so both legs are authentic, ledger-bound, and correlation-keyed, yet the
/// seller sale is absent from the reporting revenue answer window.
fn seed_out_of_window_transfer(
    fixture: &mut TwoBookFixture,
) -> Result<OutOfWindowTransferExports, String> {
    fixture.partner_usd_book.record_costed_sale_keyed(
        &transfer_sale_id("IE-OUT-OF-WINDOW"),
        "ST-USD-1",
        "SKU-RING",
        "2",
        "each",
        "200",
        "80",
        "COST-1",
        "2026-11-02T12:00:00Z",
        &transfer_leg_key("IE-OUT-OF-WINDOW", "seller"),
    )?;
    let seller_export = fixture
        .partner_usd_book
        .export_main_record(fixture.partner_usd_book.head()?.commits)?;
    fixture.partner_usd_book.refresh_watermarks();

    fixture.sole_egp_book.record_costed_lot_keyed(
        &transfer_lot_id("IE-OUT-OF-WINDOW"),
        "ST-EGP-1",
        "SKU-RING-IE",
        "CUST-CEN",
        "2",
        "each",
        "5000",
        "2026-11-02T12:30:00Z",
        &transfer_leg_key("IE-OUT-OF-WINDOW", "buyer"),
    )?;
    let buyer_export = fixture
        .sole_egp_book
        .export_main_record(fixture.sole_egp_book.head()?.commits)?;
    fixture.sole_egp_book.refresh_watermarks();

    Ok(OutOfWindowTransferExports {
        seller_export,
        buyer_export,
    })
}

fn verify_four_tier_ladder(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    sole_snapshot: &CellCutSnapshot,
    fixture: &TwoBookFixture,
    oow_exports: &OutOfWindowTransferExports,
) -> Result<(Vec<FxRateEntry>, Vec<InterEntityTransfer>), String> {
    let fx_table = vec![FxRateEntry {
        from_currency: "USD".to_owned(),
        to_currency: "EGP".to_owned(),
        rate_scaled: scaled(50),
        as_of: "2026-09-06T23:59:59Z".to_owned(),
        rate_table_pin: "fx:cbe-2026-09-06".to_owned(),
    }];
    verify_tiers_one_and_two(cells, slices, sole_snapshot, &fx_table)?;
    let matched = verify_tier_three(cells, slices, &fx_table, fixture, oow_exports)?;
    verify_tier_four(cells, slices, &fx_table, &matched)?;
    Ok((fx_table, matched))
}

fn verify_tiers_one_and_two(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    sole_snapshot: &CellCutSnapshot,
    fx_table: &[FxRateEntry],
) -> Result<(), String> {
    assert_tampered_slices_refused(cells, slices, sole_snapshot)?;
    let side_by_side_proj =
        eval_side_by_side(cells, slices).map_err(|e| format!("tier 1 failed: {e:?}"))?;
    if side_by_side_proj.is_consolidated_financial_statement
        || ccy_rev(&side_by_side_proj, "EGP").as_deref() != Some("2000")
        || ccy_rev(&side_by_side_proj, "USD").as_deref() != Some("1000")
    {
        return Err(format!(
            "unexpected tier 1 projection: {side_by_side_proj:?}"
        ));
    }

    let missing_fx = evaluate_operating_group_tier(
        OperatingGroupTier::FxTranslated,
        cells,
        slices,
        Some("EGP"),
        &[],
        &[],
        None,
        None,
    );
    let expected_missing_fx = Err(OperatingGroupRefusal::MissingFxTable {
        from_currency: "USD".to_owned(),
        to_currency: "EGP".to_owned(),
    });
    if missing_fx != expected_missing_fx {
        return Err(format!(
            "expected {expected_missing_fx:?}, got {missing_fx:?}"
        ));
    }
    let fx_translated_proj = evaluate_operating_group_tier(
        OperatingGroupTier::FxTranslated,
        cells,
        slices,
        Some("EGP"),
        fx_table,
        &[],
        None,
        None,
    )
    .map_err(|e| format!("tier 2 failed: {e:?}"))?;
    if fx_translated_proj.is_consolidated_financial_statement
        || fx_translated_proj
            .translated_revenue
            .as_ref()
            .map(Decimal::canonical)
            .as_deref()
            != Some("52000")
    {
        return Err(format!(
            "unexpected tier 2 projection: {fx_translated_proj:?}"
        ));
    }
    Ok(())
}

fn assert_slice_refused(
    label: &str,
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    expected_entity: &str,
    expected_code: SliceRefusalCode,
) -> Result<(), String> {
    match eval_side_by_side(cells, slices) {
        Err(OperatingGroupRefusal::InvalidCellCutPin {
            entity_id, code, ..
        }) if entity_id == expected_entity && code == expected_code => Ok(()),
        other => Err(format!(
            "{label}: expected InvalidCellCutPin({expected_entity}, {expected_code:?}), got {other:?}"
        )),
    }
}

fn assert_duplicate_slices_refused(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
) -> Result<(), String> {
    let sole = slices.first().cloned().ok_or("missing sole slice")?;
    let dup_entity = eval_side_by_side(cells, &[sole.clone(), sole.clone()]);
    let expected_dup_entity = Err(OperatingGroupRefusal::DuplicateEntitySlice {
        entity_id: "LE-EGP".to_owned(),
        cell_id: sole.cell_id.as_str().to_owned(),
        code: DuplicateSliceCode::DuplicateEntityId,
    });
    if dup_entity != expected_dup_entity {
        return Err(format!(
            "duplicate entity_id slice: expected {expected_dup_entity:?}, got {dup_entity:?}"
        ));
    }

    let mut same_cell_diff_entity = slices.get(1).cloned().ok_or("missing partner slice")?;
    same_cell_diff_entity.cell_id = sole.cell_id.clone();
    let dup_cell = eval_side_by_side(cells, &[sole.clone(), same_cell_diff_entity]);
    let expected_dup_cell = Err(OperatingGroupRefusal::DuplicateEntitySlice {
        entity_id: "LE-USD".to_owned(),
        cell_id: sole.cell_id.as_str().to_owned(),
        code: DuplicateSliceCode::DuplicateCellId,
    });
    if dup_cell != expected_dup_cell {
        return Err(format!(
            "duplicate cell_id slice: expected {expected_dup_cell:?}, got {dup_cell:?}"
        ));
    }
    Ok(())
}

fn assert_tampered_slices_refused(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    sole_snapshot: &CellCutSnapshot,
) -> Result<(), String> {
    assert_duplicate_slices_refused(cells, slices)?;
    let mut bad_pin_slices = slices.to_vec();
    if let Some(first) = bad_pin_slices.first_mut() {
        "forged-query-pin".clone_into(&mut first.query_pin);
    }
    assert_slice_refused(
        "mismatched query_pin",
        cells,
        &bad_pin_slices,
        "LE-EGP",
        SliceRefusalCode::ResultPinsDisagree,
    )?;
    let mut mutated_row_slices = slices.to_vec();
    if let Some(first) = mutated_row_slices.first_mut()
        && let Some(row) = first.revenue_answer.rows.values_mut().next()
    {
        row.value = Some(Decimal::parse("999999").map_err(|e| format!("{e}"))?);
    }
    assert_slice_refused(
        "mutated row value",
        cells,
        &mutated_row_slices,
        "LE-EGP",
        SliceRefusalCode::RowsOrLineageMismatch,
    )?;
    let gm_slice = slice_from_cut_snapshot(
        "LE-EGP",
        "EGP",
        sole_snapshot,
        "supply.retail.store_gross_margin_weekly",
    )?;
    let partner_slice = slices.get(1).cloned().ok_or("missing partner slice")?;
    assert_slice_refused(
        "gross-margin slice",
        cells,
        &[gm_slice.clone(), partner_slice.clone()],
        "LE-EGP",
        SliceRefusalCode::WrongQuestionName,
    )?;
    let mut spoofed_gm_slice = gm_slice;
    OPERATING_GROUP_REVENUE_QUESTION.clone_into(&mut spoofed_gm_slice.question_name);
    assert_slice_refused(
        "spoofed gross-margin slice",
        cells,
        &[spoofed_gm_slice, partner_slice],
        "LE-EGP",
        SliceRefusalCode::PlanPinMismatch,
    )?;
    let mut altered_lineage_slices = slices.to_vec();
    if let Some(first) = altered_lineage_slices.first_mut()
        && let Some(row) = first.revenue_answer.rows.values_mut().next()
        && let Some(member) = row.members.values_mut().next()
    {
        member.version = member.version.saturating_add(99);
    }
    assert_slice_refused(
        "altered row lineage",
        cells,
        &altered_lineage_slices,
        "LE-EGP",
        SliceRefusalCode::RowsOrLineageMismatch,
    )
}

/// Verify that a valid historical cut STILL passes authentication after
/// subsequent live commits AND live feed frontier changes on the owning cell,
/// while altered disclosed handles, read tokens, historical contexts, and
/// forged `query_pin`s on that cut are all refused with exact codes.
fn verify_historical_cut_query_pin_enforcement(
    fixture: &mut TwoBookFixture,
    slices: &[EntityReportingSlice],
) -> Result<(), String> {
    fixture
        .sole_egp_book
        .register_sku("SKU-POST-CUT-HIST", "dry_goods", "each")?;
    fixture.sole_egp_book.record_costed_sale(
        "SALE-EGP-POST-CUT-LIVE",
        "ST-EGP-1",
        "SKU-DRESS",
        "5",
        "each",
        "1500",
        "100",
        "COST-1",
        "2026-09-05T12:00:00Z",
    )?;
    let post_cut_feed = json!({
        "pos_line_id": "POS-POST-CUT-HIST", "branch_code": "ST-EGP-1",
        "barcode_sku": "SKU-DRESS", "qty": 1, "uom": "PCS",
        "net_amount": 500, "ccy": "EGP", "sold_at": "2026-09-05T13:00:00Z",
    })
    .to_string();
    let (_, clean) = fixture.sole_egp_book.ingest_feed(&FeedRow {
        feed_id: POS_FEED_ID,
        mapping: POS_FEED_ID,
        dataset: "pos_sale_line",
        source: "synthetic-pos",
        event: "ev-pos-post-cut-hist",
        record: "POS-POST-CUT-HIST",
        payload: &post_cut_feed,
    })?;
    if !clean {
        return Err("post-cut POS feed row quarantined unexpectedly".to_owned());
    }
    fixture.sole_egp_book.refresh_watermarks();

    let cells = [&fixture.sole_egp_book, &fixture.partner_usd_book];
    let hist_proj = eval_side_by_side(&cells, slices)
        .map_err(|e| format!("valid historical cut must succeed after live changes: {e:?}"))?;
    if ccy_rev(&hist_proj, "EGP").as_deref() != Some("2000") {
        return Err(format!(
            "historical cut projection drifted after post-cut commit/frontier change: {hist_proj:?}"
        ));
    }
    assert_historical_handle_and_token_tampering_refused(&cells, slices)
}

fn assert_historical_handle_and_token_tampering_refused(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
) -> Result<(), String> {
    let mut forged_pin = slices.to_vec();
    if let Some(first) = forged_pin.first_mut() {
        "forged-historical-query-pin".clone_into(&mut first.query_pin);
        "forged-historical-query-pin".clone_into(&mut first.revenue_answer.query_pin);
    }
    assert_slice_refused(
        "historical cut with forged query_pin",
        cells,
        &forged_pin,
        "LE-EGP",
        SliceRefusalCode::PlanPinMismatch,
    )?;

    let mut bad_lineage = slices.to_vec();
    if let Some(first) = bad_lineage.first_mut() {
        "0000000000000000000000000000000000000000000000000000000000000000"
            .clone_into(&mut first.revenue_answer.lineage_ref);
    }
    assert_slice_refused(
        "altered disclosed lineage_ref handle",
        cells,
        &bad_lineage,
        "LE-EGP",
        SliceRefusalCode::LineageHandleMismatch,
    )?;

    let mut bad_rev_hash = slices.to_vec();
    if let Some(first) = bad_rev_hash.first_mut() {
        "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            .clone_into(&mut first.revenue_answer.revision.hash);
    }
    assert_slice_refused(
        "altered disclosed revision hash handle",
        cells,
        &bad_rev_hash,
        "LE-EGP",
        SliceRefusalCode::RevisionHandleMismatch,
    )?;

    let mut bad_rev_seq = slices.to_vec();
    if let Some(first) = bad_rev_seq.first_mut() {
        first.revenue_answer.revision.seq = first.revenue_answer.revision.seq.saturating_add(1);
    }
    assert_slice_refused(
        "altered disclosed revision seq",
        cells,
        &bad_rev_seq,
        "LE-EGP",
        SliceRefusalCode::RevisionHandleMismatch,
    )?;

    let mut bad_token = slices.to_vec();
    if let Some(first) = bad_token.first_mut() {
        "9.9.9".clone_into(&mut first.read_token.context.authority_pin.policy_version);
    }
    assert_slice_refused(
        "altered ReadToken authority_pin",
        cells,
        &bad_token,
        "LE-EGP",
        SliceRefusalCode::ReadTokenValidationFailed,
    )?;

    let mut bad_hist_ctx = slices.to_vec();
    if let Some(first) = bad_hist_ctx.first_mut() {
        first.revenue_answer.context.now_ms = first.revenue_answer.context.now_ms.saturating_sub(1);
    }
    assert_slice_refused(
        "altered historical QueryContext now_ms",
        cells,
        &bad_hist_ctx,
        "LE-EGP",
        SliceRefusalCode::UntrustedHistoricalContext,
    )
}

fn verify_tier_three(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    fixture: &TwoBookFixture,
    oow_exports: &OutOfWindowTransferExports,
) -> Result<Vec<InterEntityTransfer>, String> {
    let valid_seller_leg = TransferLegEvidence {
        export_record: fixture.seller_transfer_export.clone(),
        object_type: "supply.PosSale".to_owned(),
        object_id: transfer_sale_id("IE-OK-1"),
    };
    let valid_buyer_leg = TransferLegEvidence {
        export_record: fixture.buyer_transfer_export.clone(),
        object_type: "supply.StockLot".to_owned(),
        object_id: transfer_lot_id("IE-OK-1"),
    };
    verify_tier_three_refusals(
        cells,
        slices,
        fx_table,
        fixture,
        oow_exports,
        &valid_seller_leg,
        &valid_buyer_leg,
    )?;

    let single_xfer = two_book_xfer("IE-OK-1", None, valid_seller_leg, valid_buyer_leg);
    // Case A: duplicate transfer_id hits seen_transfers guard.
    assert_transfers_refused(
        "duplicate transfer_id pair",
        cells,
        slices,
        fx_table,
        &[single_xfer.clone(), single_xfer.clone()],
        "IE-OK-1",
        TransferRefusalCode::DuplicateTransferId,
    )?;
    // Case B: reusing the same committed legs under a DIFFERENT transfer_id hits per-leg guard.
    let reused_legs_diff_id = InterEntityTransfer {
        transfer_id: "IE-OK-1-REUSED-LEG".to_owned(),
        ..single_xfer.clone()
    };
    assert_transfers_refused(
        "reused leg under different transfer_id",
        cells,
        slices,
        fx_table,
        &[single_xfer.clone(), reused_legs_diff_id],
        "IE-OK-1-REUSED-LEG",
        TransferRefusalCode::DuplicateTransferLeg,
    )?;

    let matched = vec![single_xfer];
    let netted_proj = evaluate_operating_group_tier(
        OperatingGroupTier::InterEntityNetted,
        cells,
        slices,
        Some("EGP"),
        fx_table,
        &matched,
        None,
        None,
    )
    .map_err(|e| format!("tier 3 failed: {e:?}"))?;
    if netted_proj.is_consolidated_financial_statement
        || netted_proj
            .net_group_revenue
            .as_ref()
            .map(Decimal::canonical)
            .as_deref()
            != Some("42000")
    {
        return Err(format!("unexpected tier 3 projection: {netted_proj:?}"));
    }
    Ok(matched)
}

fn two_book_xfer(
    id: &str,
    rate: Option<FxRateEntry>,
    seller_leg: TransferLegEvidence,
    buyer_leg: TransferLegEvidence,
) -> InterEntityTransfer {
    InterEntityTransfer {
        transfer_id: id.to_owned(),
        seller_entity_id: "LE-USD".to_owned(),
        buyer_entity_id: "LE-EGP".to_owned(),
        currency: "USD".to_owned(),
        settlement_fx_rate: rate,
        seller_leg: Some(seller_leg),
        buyer_leg: Some(buyer_leg),
    }
}

struct TierThreeRefusalCase {
    label: &'static str,
    transfer: InterEntityTransfer,
    expected_code: TransferRefusalCode,
}

fn verify_tier_three_refusals(
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    fixture: &TwoBookFixture,
    oow_exports: &OutOfWindowTransferExports,
    valid_seller_leg: &TransferLegEvidence,
    valid_buyer_leg: &TransferLegEvidence,
) -> Result<(), String> {
    let cases =
        build_tier_three_refusal_cases(fixture, oow_exports, valid_seller_leg, valid_buyer_leg);
    for case in cases {
        let xfer_id = case.transfer.transfer_id.clone();
        assert_transfers_refused(
            case.label,
            cells,
            slices,
            fx_table,
            &[case.transfer],
            &xfer_id,
            case.expected_code,
        )?;
    }
    Ok(())
}

fn transfer_leg(rec: &ExportRecord, kind: &str, id: &str) -> TransferLegEvidence {
    TransferLegEvidence {
        export_record: rec.clone(),
        object_type: kind.to_owned(),
        object_id: id.to_owned(),
    }
}

fn push_export_tamper_cases(
    cases: &mut Vec<TierThreeRefusalCase>,
    fixture: &TwoBookFixture,
    valid_seller_leg: &TransferLegEvidence,
    valid_buyer_leg: &TransferLegEvidence,
) {
    let mut tampered = fixture.seller_transfer_export.clone();
    "sha256:forged-pin".clone_into(&mut tampered.receipt.hash);
    let sale_id = transfer_sale_id("IE-OK-1");
    let lot_id = transfer_lot_id("IE-OK-1");
    cases.push(TierThreeRefusalCase {
        label: "tampered receipt hash",
        transfer: two_book_xfer(
            "IE-OK-1",
            None,
            transfer_leg(&tampered, "supply.PosSale", &sale_id),
            valid_buyer_leg.clone(),
        ),
        expected_code: TransferRefusalCode::ExportVerificationFailed,
    });
    cases.push(TierThreeRefusalCase {
        label: "unrelated ledger-tip export",
        transfer: two_book_xfer(
            "IE-OK-1",
            None,
            valid_seller_leg.clone(),
            transfer_leg(&fixture.unrelated_tip_export, "supply.StockLot", &lot_id),
        ),
        expected_code: TransferRefusalCode::ObjectNotCommitted,
    });
    cases.push(TierThreeRefusalCase {
        label: "wrong-cell export record",
        transfer: two_book_xfer(
            "IE-OK-1",
            None,
            transfer_leg(&fixture.buyer_transfer_export, "supply.PosSale", &sale_id),
            valid_buyer_leg.clone(),
        ),
        expected_code: TransferRefusalCode::CellIdMismatch,
    });
}

fn build_tier_three_refusal_cases(
    fixture: &TwoBookFixture,
    oow_exports: &OutOfWindowTransferExports,
    valid_seller_leg: &TransferLegEvidence,
    valid_buyer_leg: &TransferLegEvidence,
) -> Vec<TierThreeRefusalCase> {
    let wrong_spot = FxRateEntry {
        from_currency: "USD".to_owned(),
        to_currency: "EGP".to_owned(),
        rate_scaled: scaled(40),
        as_of: "2026-09-02T12:30:00Z".to_owned(),
        rate_table_pin: "fx:wrong-spot".to_owned(),
    };
    let oow_sale_id = transfer_sale_id("IE-OUT-OF-WINDOW");
    let oow_lot_id = transfer_lot_id("IE-OUT-OF-WINDOW");
    let mut cases = Vec::with_capacity(6);
    push_export_tamper_cases(&mut cases, fixture, valid_seller_leg, valid_buyer_leg);
    cases.push(TierThreeRefusalCase {
        label: "unrelated same-amount sale & lot",
        transfer: two_book_xfer(
            "IE-UNRELATED-AMT",
            None,
            transfer_leg(
                &fixture.unrelated_same_amt_sale_export,
                "supply.PosSale",
                "SALE-USD-EXT-A",
            ),
            transfer_leg(
                &fixture.unrelated_same_amt_lot_export,
                "supply.StockLot",
                "LOT-EGP-UNRELATED",
            ),
        ),
        expected_code: TransferRefusalCode::CorrelationKeyMismatch,
    });
    cases.push(TierThreeRefusalCase {
        label: "out-of-window seller leg",
        transfer: two_book_xfer(
            "IE-OUT-OF-WINDOW",
            None,
            transfer_leg(&oow_exports.seller_export, "supply.PosSale", &oow_sale_id),
            transfer_leg(&oow_exports.buyer_export, "supply.StockLot", &oow_lot_id),
        ),
        expected_code: TransferRefusalCode::SellerSaleAbsentFromWindow,
    });
    cases.push(TierThreeRefusalCase {
        label: "mismatched bilateral amounts",
        transfer: two_book_xfer(
            "IE-OK-1",
            Some(wrong_spot),
            valid_seller_leg.clone(),
            valid_buyer_leg.clone(),
        ),
        expected_code: TransferRefusalCode::AsymmetricBilateralAmounts,
    });
    cases
}

pub(super) fn assert_transfers_refused(
    label: &str,
    cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    fx_table: &[FxRateEntry],
    transfers: &[InterEntityTransfer],
    expected_transfer_id: &str,
    expected_code: TransferRefusalCode,
) -> Result<(), String> {
    let outcome = evaluate_operating_group_tier(
        OperatingGroupTier::InterEntityNetted,
        cells,
        slices,
        Some("EGP"),
        fx_table,
        transfers,
        None,
        None,
    );
    match outcome {
        Err(OperatingGroupRefusal::UnmatchedInterEntityTransfer {
            transfer_id, code, ..
        }) if transfer_id == expected_transfer_id && code == expected_code => Ok(()),
        other => Err(format!(
            "{label}: expected UnmatchedInterEntityTransfer({expected_transfer_id}, {expected_code:?}), got {other:?}"
        )),
    }
}
