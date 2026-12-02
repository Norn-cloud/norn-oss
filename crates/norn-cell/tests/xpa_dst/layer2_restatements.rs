//! Layer 2C — Dedicated bitemporal in-place restatement verification on
//! existing W9 (`2026-08-31`) objects, including governed atomic `UnitCost`
//! correction through `CellHost::commit` (`LAW-LINK-1`).

use norn_cell::compute::QueryContext;
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::{KnowledgeCutoff, ObjectRecord};
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::RuntimeValue;
use norn_ir::canonical::HashProfile;
use norn_ir::provenance::UtcTimestamp;
use norn_kernel::{LogicalTime, ObservationId, Observed, Provenance};
use serde_json::json;

use super::actions::StoreKpiInput;
use super::cuts::{bucket_decimal_exact, cell_id_for_entity, scalar};
use super::env::{
    COSTS_FEED_ID, DEFAULT_CLOCK_MS, EntityCell, FEED_PARTITION, FeedRow, RetailCell,
};
use super::prng::decimal_to_scaled;

/// Build one canonical `norn.raw_observation/v1` envelope for `capture_source_page`.
///
/// # Errors
/// Returns an error if the JSON payload fails decoding or canonical hashing.
pub(super) fn raw_obs(
    source: &str,
    event: &str,
    record: &str,
    payload: &str,
    observed_at_ms: u64,
) -> Result<Observed<RuntimeValue>, String> {
    let value = RuntimeValue::from_json_text(payload).map_err(|e| format!("{e:?}"))?;
    let digest = HashProfile::Norn1
        .hash_json(payload)
        .map_err(|e| format!("{e:?}"))?;
    Ok(Observed {
        id: ObservationId(event.to_owned()),
        provenance: Provenance {
            source: source.to_owned(),
            source_id: record.to_owned(),
            mapping_version: "retail-pipeline/1".to_owned(),
            observed_at: LogicalTime::from_millis(observed_at_ms),
        },
        input: norn_ir::runtime_object! {
            "contract" => "norn.raw_observation/v1",
            "source" => source,
            "source_id" => record,
            "event_id" => event,
            "source_version" => "1",
            "pipeline_version" => "retail-pipeline/1",
            "kind" => "upsert",
            "extracted_at" => observed_at_ms,
            "payload" => value,
            "payload_digest" => digest,
        },
    })
}

#[must_use]
pub(super) fn map_input(mapping: &str, dataset: &str) -> MappingInput {
    MappingInput {
        mapping: mapping.to_owned(),
        dataset: dataset.to_owned(),
        connector_instance: "retail-lab".to_owned(),
        partition: FEED_PARTITION.to_owned(),
        recorded_at: UtcTimestamp("2026-09-07T12:00:00Z".to_owned()),
    }
}

const MAX_SCAN_PAGES: usize = 10_000;

/// Scan every object of `object_type` in `world` to exhaustion using keyset
/// cursor pagination (`StoreReader::list_after`), failing closed on zero page
/// size, non-monotonic cursor cycles, or exceeding `MAX_SCAN_PAGES`.
pub(super) fn scan_all_objects_paged(
    cell: &RetailCell,
    world: &str,
    object_type: &str,
    page_size: usize,
) -> Result<Vec<ObjectRecord>, String> {
    scan_all_objects_paged_with_limit(cell, world, object_type, page_size, MAX_SCAN_PAGES)
}

/// Scan every object of `object_type` in `world` to exhaustion using keyset
/// cursor pagination (`StoreReader::list_after`), failing closed on zero
/// `page_size`, zero `max_pages`, non-monotonic cursor cycles, or exceeding
/// `max_pages`.
pub(super) fn scan_all_objects_paged_with_limit(
    cell: &RetailCell,
    world: &str,
    object_type: &str,
    page_size: usize,
    max_pages: usize,
) -> Result<Vec<ObjectRecord>, String> {
    if page_size == 0 {
        return Err(format!("scan {object_type}: page_size must be positive"));
    }
    if max_pages == 0 {
        return Err(format!("scan {object_type}: max_pages must be positive"));
    }
    let reader = cell.store().read();
    let mut all_rows = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..max_pages {
        let page = reader
            .list_after(world, object_type, cursor.as_deref(), page_size)
            .map_err(|e| format!("list_after {object_type} (cursor={cursor:?}): {e}"))?;
        if page.is_empty() {
            return Ok(all_rows);
        }
        let mut prev_id = cursor.as_deref();
        for row in &page {
            if let Some(prev) = prev_id
                && row.id.as_str() <= prev
            {
                return Err(format!(
                    "list_after {object_type}: cursor cycle ({prev} -> {})",
                    row.id
                ));
            }
            prev_id = Some(row.id.as_str());
        }
        let page_len = page.len();
        all_rows.extend(page);
        if page_len < page_size {
            return Ok(all_rows);
        }
        let next_cursor = all_rows
            .last()
            .map(|row| row.id.clone())
            .ok_or_else(|| format!("list_after {object_type}: empty page lacked last id"))?;
        cursor = Some(next_cursor);
    }
    Err(format!(
        "list_after {object_type}: exceeded hard page guard ({max_pages} pages)"
    ))
}

/// Ingest one clean `supply.UnitCostEvidence` row on `COSTS_FEED_ID`.
///
/// # Errors
/// Returns an error if ingestion fails or quarantines unexpectedly.
pub fn ingest_cost_ev_row(
    cell: &mut EntityCell,
    cost_id: &str,
    sku_code: &str,
    unit_cost: i64,
    eff_ts: &str,
    event: &str,
) -> Result<(), String> {
    let payload = json!({
        "cost_id": cost_id, "sku_code": sku_code, "vendor_code": "ATELIER-01",
        "unit_cost": unit_cost, "ccy": cell.currency, "effective_from": eff_ts,
    })
    .to_string();
    let (_, clean) = cell.ingest_feed(&FeedRow {
        feed_id: COSTS_FEED_ID,
        mapping: COSTS_FEED_ID,
        dataset: "unit_cost",
        source: "synthetic-cost",
        event,
        record: cost_id,
        payload: &payload,
    })?;
    if !clean {
        return Err(format!(
            "UnitCostEvidence {cost_id} quarantined unexpectedly"
        ));
    }
    Ok(())
}

/// Evaluate `supply.on_hand_weekly` for `warehouse_id` on `2026-07-06`,
/// optionally pinned to a historical [`KnowledgeCutoff`].
///
/// # Errors
/// Returns an error if evaluation or bucket decoding fails.
pub fn eval_wh_on_hand_scaled(
    cell: &EntityCell,
    plan: &QuestionPlan,
    ctx: QueryContext,
    cutoff: Option<KnowledgeCutoff>,
    warehouse_id: &str,
) -> Result<i128, String> {
    let result = match cutoff {
        Some(cut) => {
            cell.cell()?
                .store()
                .evaluate_question_known_at(plan, ctx, cut, |_| Ok(true))
                .map_err(|e| format!("on_hand known_at: {e}"))?
                .result
        }
        None => cell
            .cell()?
            .store()
            .evaluate_question(plan, ctx, |_| Ok(true))
            .map_err(|e| format!("on_hand live: {e}"))?,
    };
    bucket_decimal_exact(&result, &["each", warehouse_id, "2026-07-06"])
        .ok_or_else(|| format!("missing warehouse on_hand bucket for {warehouse_id}"))
        .and_then(decimal_to_scaled)
}

/// Read back a committed `supply.PosSale` from `cell` and assert its exact
/// `applied_unit_cost`, `costed_ref`, and `gross_margin` (plus optional `cogs_amount`).
///
/// # Errors
/// Returns an error if the sale is absent or any field disagrees with expectations.
pub fn assert_committed_sale_cost_and_margin(
    cell: &EntityCell,
    sale_id: &str,
    expected_unit_cost: i64,
    expected_cost_ref: &str,
    expected_cogs: Option<i64>,
    expected_margin: i64,
) -> Result<(), String> {
    let committed = cell
        .cell()?
        .store()
        .read()
        .object("main", "supply.PosSale", sale_id)
        .map_err(|e| format!("read committed sale {sale_id}: {e}"))?
        .ok_or_else(|| format!("missing committed sale {sale_id}"))?;
    let actual_cost = committed.values.get("applied_unit_cost").map(scalar);
    let actual_ref = committed.values.get("costed_ref").map(scalar);
    let actual_cogs = committed.values.get("cogs_amount").map(scalar);
    let actual_margin = committed.values.get("gross_margin").map(scalar);
    let cogs_ok =
        expected_cogs.is_none_or(|want| actual_cogs.as_deref() == Some(&want.to_string()));
    if actual_cost.as_deref() != Some(&expected_unit_cost.to_string())
        || actual_ref.as_deref() != Some(expected_cost_ref)
        || !cogs_ok
        || actual_margin.as_deref() != Some(&expected_margin.to_string())
    {
        return Err(format!(
            "restated sale {sale_id} committed mismatch: cost={actual_cost:?} (want {expected_unit_cost}) ref={actual_ref:?} (want {expected_cost_ref}) cogs={actual_cogs:?} (want {expected_cogs:?}) margin={actual_margin:?} (want {expected_margin})"
        ));
    }
    Ok(())
}

/// Dedicated bitemporal check performing genuine **in-place** restatements on
/// existing W9 (`2026-08-31`) objects — governed atomic `UnitCost` correction
/// via `CellHost::commit` (`LAW-LINK-1`), `InventorySnapshot`
/// (`supply.position.restate`), `StockLot` (`supply.stock_lot.update_balance`),
/// `StoreCount` (`supply.store_count.recount`), `StoreCommercialRollup`
/// (`supply.store_kpi.refresh`), and `UnitCostEvidence` (in-place feed upsert
/// on the same `cost_id`) — asserting via `evaluate_question_known_at` that
/// `prior_cutoff` returns the exact ORIGINAL W9 answers while live evaluation
/// returns the exact RESTATED W9 answers and subsequent sales commit at the
/// restated `unit_cost = 120` / `COST-LATE-0-V2`.
///
/// # Errors
/// Returns an error if bitemporal preservation or restated W9 assertion fails.
pub fn verify_late_arriving_unit_cost_on_existing_sku(seed: u64) -> Result<(), String> {
    let (mut cell, prior_cutoff, prior_ctx) = seed_late_cost_cell(seed)?;
    apply_w9_unit_cost_restatement(&mut cell, &prior_ctx, prior_cutoff)?;
    apply_w9_position_and_kpi_updates(&mut cell)?;
    assert_bitemporal_w9_pair(
        &cell,
        &cell.pack.supply_question("supply.on_hand_weekly")?,
        &prior_ctx,
        prior_cutoff,
        &["each", "WH-LATE-1", "2026-08-31"],
        "40",
        "20",
        "InventorySnapshot restatement",
    )?;
    assert_bitemporal_w9_pair(
        &cell,
        &cell
            .pack
            .retail_question("supply.retail.store_stock_value_weekly")?,
        &prior_ctx,
        prior_cutoff,
        &["EGP", "ST-LATE-1", "costed", "2026-08-31"],
        "4000",
        "2000",
        "StockLot in-place update",
    )?;
    assert_bitemporal_w9_pair(
        &cell,
        &cell
            .pack
            .retail_question("supply.retail.store_gross_margin_weekly")?,
        &prior_ctx,
        prior_cutoff,
        &["EGP", "ST-LATE-1", "costed", "2026-08-31"],
        "1000",
        "1200",
        "Governed UnitCost restatement gross margin",
    )?;
    assert_bitemporal_w9_pair(
        &cell,
        &cell
            .pack
            .retail_question("supply.retail.store_weeks_of_supply_weekly")?,
        &prior_ctx,
        prior_cutoff,
        &["each", "ST-LATE-1", "SKU-LATE-0", "2026-08-31"],
        "2",
        "0.5",
        "StoreCommercialRollup WOS refresh",
    )?;
    assert_bitemporal_w9_pair(
        &cell,
        &cell
            .pack
            .retail_question("supply.retail.store_gmroi_weekly")?,
        &prior_ctx,
        prior_cutoff,
        &["EGP", "ST-LATE-1", "SKU-LATE-0", "2026-08-31"],
        "0.2",
        "0.3",
        "StoreCommercialRollup GMROI refresh",
    )?;
    verify_atomic_rollup_population_sum_after_post_rollup_sale(seed)
}

/// Regression test (Major 2): Sale 1 (`margin = 1000`) -> Rollup created
/// (`period_gross_margin = 1000`) -> Sale 2 (`margin = 1000`, in-window)
/// committed AFTER rollup -> `restate_unit_cost_governed` restates unit cost
/// `100 -> 120` (both sales now have `gross_margin = 600`) -> assert the
/// rollup's immediate post-commit `period_gross_margin` is `1200` (NOT `200`)
/// and live GMROI matches `1200 / 5000 = 0.24`.
fn verify_atomic_rollup_population_sum_after_post_rollup_sale(seed: u64) -> Result<(), String> {
    let (mut cell, _, _) = seed_late_cost_cell(seed.wrapping_add(1))?;
    cell.record_costed_sale(
        "SALE-LATE-W9-POST-ROLLUP",
        "ST-LATE-1",
        "SKU-LATE-0",
        "20",
        "each",
        "3000",
        "100",
        "COST-LATE-0-V1",
        "2026-09-02T15:00:00Z",
    )?;
    let restated_count = cell.restate_unit_cost_governed(
        "SKU-LATE-0",
        "COST-LATE-0-V2",
        "120",
        "2026-08-31T00:00:00Z",
    )?;
    if restated_count != 2 {
        return Err(format!(
            "expected 2 restated in-window sales on SKU-LATE-0, got {restated_count}"
        ));
    }
    assert_committed_sale_cost_and_margin(
        &cell,
        "SALE-LATE-W9-1",
        120,
        "COST-LATE-0-V2",
        Some(2400),
        600,
    )?;
    assert_committed_sale_cost_and_margin(
        &cell,
        "SALE-LATE-W9-POST-ROLLUP",
        120,
        "COST-LATE-0-V2",
        Some(2400),
        600,
    )?;
    let rollup = cell
        .cell()?
        .store()
        .read()
        .object("main", "supply.StoreCommercialRollup", "KPI-LATE-W9")
        .map_err(|e| format!("read restated KPI-LATE-W9: {e}"))?
        .ok_or("missing KPI-LATE-W9 after post-rollup sale restatement")?;
    let actual_ref = rollup.values.get("costed_ref").map(scalar);
    let actual_gm = rollup.values.get("period_gross_margin").map(scalar);
    if actual_ref.as_deref() != Some("COST-LATE-0-V2") || actual_gm.as_deref() != Some("1200") {
        return Err(format!(
            "atomic rollup sum after post-rollup sale mismatch: costed_ref={actual_ref:?} period_gross_margin={actual_gm:?} (want 1200)"
        ));
    }
    let gmroi_ans = cell.answer("supply.retail.store_gmroi_weekly")?;
    let gmroi = bucket_decimal_exact(
        &gmroi_ans,
        &["EGP", "ST-LATE-1", "SKU-LATE-0", "2026-08-31"],
    )
    .ok_or("missing post-restatement GMROI bucket")?;
    if gmroi.canonical() != "0.24" {
        return Err(format!(
            "post-restatement GMROI expected 0.24 (1200/5000), got {}",
            gmroi.canonical()
        ));
    }
    verify_paged_object_scan(&cell)
}

/// Verify multi-page cursor pagination (`page_size = 1`) returns the EXACT
/// ordered sale IDs and fails closed on `page_size = 0`, `max_pages = 0`, and
/// exceeding `max_pages = 1` over 2 committed sales.
fn verify_paged_object_scan(cell: &EntityCell) -> Result<(), String> {
    let paged_sales = scan_all_objects_paged(cell.cell()?, "main", "supply.PosSale", 1)?;
    let actual_ids: Vec<String> = paged_sales.into_iter().map(|row| row.id).collect();
    let expected_ids = vec![
        "SALE-LATE-W9-1".to_owned(),
        "SALE-LATE-W9-POST-ROLLUP".to_owned(),
    ];
    if actual_ids != expected_ids {
        return Err(format!(
            "paged PosSale scan (page_size=1) expected exact ordered IDs {expected_ids:?}, got {actual_ids:?}"
        ));
    }
    let zero_page_err = scan_all_objects_paged(cell.cell()?, "main", "supply.PosSale", 0);
    if zero_page_err.as_ref().err().map(String::as_str)
        != Some("scan supply.PosSale: page_size must be positive")
    {
        return Err(format!(
            "paged scan with page_size=0 must fail closed, got {zero_page_err:?}"
        ));
    }
    let zero_limit_err =
        scan_all_objects_paged_with_limit(cell.cell()?, "main", "supply.PosSale", 1, 0);
    if zero_limit_err.as_ref().err().map(String::as_str)
        != Some("scan supply.PosSale: max_pages must be positive")
    {
        return Err(format!(
            "paged scan with max_pages=0 must fail closed, got {zero_limit_err:?}"
        ));
    }
    let bound_err = scan_all_objects_paged_with_limit(cell.cell()?, "main", "supply.PosSale", 1, 1);
    let expected_bound_err = "list_after supply.PosSale: exceeded hard page guard (1 pages)";
    if bound_err.as_ref().err().map(String::as_str) != Some(expected_bound_err) {
        return Err(format!(
            "paged scan exceeding max_pages=1 expected Err({expected_bound_err:?}), got {bound_err:?}"
        ));
    }
    Ok(())
}

fn apply_w9_unit_cost_restatement(
    cell: &mut EntityCell,
    prior_ctx: &QueryContext,
    prior_cutoff: KnowledgeCutoff,
) -> Result<(), String> {
    let prior_cost_ev_count = cell.object_count("supply.UnitCostEvidence")?;
    let cost_payload = json!({
        "cost_id": "COST-LATE-0-EV", "sku_code": "SKU-LATE-0", "vendor_code": "ATELIER-01",
        "unit_cost": 120, "ccy": "EGP", "effective_from": "2026-08-31T00:00:00Z",
    })
    .to_string();
    let (_, clean) = cell.ingest_feed(&FeedRow {
        feed_id: COSTS_FEED_ID,
        mapping: COSTS_FEED_ID,
        dataset: "unit_cost",
        source: "synthetic-cost",
        event: "ev-late-cost-restate-1",
        record: "COST-LATE-0-EV",
        payload: &cost_payload,
    })?;
    if !clean || cell.object_count("supply.UnitCostEvidence")? != prior_cost_ev_count {
        return Err(
            "in-place UnitCostEvidence restatement must update existing cost_id".to_owned(),
        );
    }
    let restated_count = cell.restate_unit_cost_governed(
        "SKU-LATE-0",
        "COST-LATE-0-V2",
        "120",
        "2026-08-31T00:00:00Z",
    )?;
    if restated_count != 1 {
        return Err(format!(
            "expected 1 restated prior sale on SKU-LATE-0, got {restated_count}"
        ));
    }
    assert_immediate_post_restatement_atomicity(cell, prior_ctx, prior_cutoff)?;
    let (stale_code, _) = cell.refused(
        "supply.pos_sale.record",
        "clerk:hana",
        json!({
            "sale_id": "SALE-LATE-STALE-COST", "store_id": "ST-LATE-1", "sku_id": "SKU-LATE-0",
            "sold_qty": "20", "unit": "each", "net_revenue": "3000",
            "applied_unit_cost": "100", "cost_status": "costed",
            "costed_ref": "COST-LATE-0-V1", "currency": "EGP", "sold_at": "2026-09-03T11:00:00Z",
        }),
    )?;
    if stale_code != "action.precondition_failed" {
        return Err(format!(
            "stale pre-restatement unit cost MUST refuse, got {stale_code}"
        ));
    }
    cell.record_costed_sale(
        "SALE-LATE-W9-2",
        "ST-LATE-1",
        "SKU-LATE-0",
        "20",
        "each",
        "3000",
        "120",
        "COST-LATE-0-V2",
        "2026-09-03T12:00:00Z",
    )?;
    assert_committed_sale_cost_and_margin(
        cell,
        "SALE-LATE-W9-2",
        120,
        "COST-LATE-0-V2",
        Some(2400),
        600,
    )
}

/// Immediately after the single atomic `restate_unit_cost_governed` commit —
/// BEFORE any subsequent sale or separate `refresh_store_kpi` — verify that
/// `PosSale/SALE-LATE-W9-1` and `StoreCommercialRollup/KPI-LATE-W9` both
/// reflect the restated margin (`600`) and restated GMROI (`600 / 5000 = 0.12`)
/// while `prior_cutoff` preserves `1000` and `0.2`.
fn assert_immediate_post_restatement_atomicity(
    cell: &EntityCell,
    prior_ctx: &QueryContext,
    prior_cutoff: KnowledgeCutoff,
) -> Result<(), String> {
    assert_committed_sale_cost_and_margin(
        cell,
        "SALE-LATE-W9-1",
        120,
        "COST-LATE-0-V2",
        Some(2400),
        600,
    )?;
    let rollup = cell
        .cell()?
        .store()
        .read()
        .object("main", "supply.StoreCommercialRollup", "KPI-LATE-W9")
        .map_err(|e| format!("read restated KPI-LATE-W9: {e}"))?
        .ok_or("missing KPI-LATE-W9 after atomic cost restatement")?;
    let actual_ref = rollup.values.get("costed_ref").map(scalar);
    let actual_gm = rollup.values.get("period_gross_margin").map(scalar);
    if actual_ref.as_deref() != Some("COST-LATE-0-V2") || actual_gm.as_deref() != Some("600") {
        return Err(format!(
            "atomic cost restatement left stale KPI-LATE-W9: costed_ref={actual_ref:?} period_gross_margin={actual_gm:?}"
        ));
    }
    assert_bitemporal_w9_pair(
        cell,
        &cell
            .pack
            .retail_question("supply.retail.store_gross_margin_weekly")?,
        prior_ctx,
        prior_cutoff,
        &["EGP", "ST-LATE-1", "costed", "2026-08-31"],
        "1000",
        "600",
        "Immediate post-restatement gross margin",
    )?;
    assert_bitemporal_w9_pair(
        cell,
        &cell
            .pack
            .retail_question("supply.retail.store_gmroi_weekly")?,
        prior_ctx,
        prior_cutoff,
        &["EGP", "ST-LATE-1", "SKU-LATE-0", "2026-08-31"],
        "0.2",
        "0.12",
        "Immediate post-restatement GMROI",
    )
}

fn apply_w9_position_and_kpi_updates(cell: &mut EntityCell) -> Result<(), String> {
    cell.record_inventory_position(
        true,
        "SNAP-LATE-W9",
        "WH-LATE-1",
        "SKU-LATE-0",
        "20",
        "2026-09-04T12:00:00Z",
        "AUDIT-LATE-W9-2",
    )?;
    cell.update_lot_balance(
        "LOT-LATE-1",
        "ST-LATE-1",
        "SKU-LATE-0",
        "20",
        "40",
        "100",
        "2026-09-04T12:00:00Z",
    )?;
    cell.record_store_count(
        true,
        "ST-LATE-1/SKU-LATE-0/on_hand",
        "ST-LATE-1",
        "SKU-LATE-0",
        "20",
        "each",
        "on_hand",
        "2026-09-04T14:00:00Z",
        "CC-LATE-2",
    )?;
    cell.refresh_store_kpi(&StoreKpiInput {
        rollup_id: "KPI-LATE-W9",
        store_id: "ST-LATE-1",
        sku_id: "SKU-LATE-0",
        period_week: "2026-08-31",
        unit: "each",
        on_hand_count_id: "ST-LATE-1/SKU-LATE-0/on_hand",
        opening_cut_id: "CUT-LATE-W9-OPEN",
        count_ref: "CC-LATE-2",
        count_as_of: "2026-09-04T14:00:00Z",
        costed_ref: "COST-LATE-0-V2",
        period_start: "2026-08-31T00:00:00Z",
        period_end: "2026-09-06T23:59:59.999999999Z",
        sales_weeks: 1,
        on_hand_qty: "20",
        avg_weekly_sales_qty: "40",
        period_gross_margin: "1200",
        opening_stock_value: "6000",
        closing_stock_value: "2000",
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "bitemporal prior-cut vs live comparison on one existing W9 bucket"
)]
fn assert_bitemporal_w9_pair(
    cell: &EntityCell,
    plan: &norn_checker::metric::compute::QuestionPlan,
    prior_ctx: &QueryContext,
    prior_cutoff: KnowledgeCutoff,
    bucket: &[&str],
    expected_prior: &str,
    expected_live: &str,
    label: &str,
) -> Result<(), String> {
    let prior = cell
        .cell()?
        .store()
        .evaluate_question_known_at(plan, prior_ctx.clone(), prior_cutoff, |_| Ok(true))
        .map_err(|e| format!("{label} known_at: {e}"))?;
    let prior_val = bucket_decimal_exact(&prior.result, bucket)
        .ok_or_else(|| format!("{label}: missing prior W9 bucket {bucket:?}"))?;
    if prior_val.canonical() != expected_prior {
        return Err(format!(
            "{label}: prior cut expected {expected_prior}, got {}",
            prior_val.canonical()
        ));
    }
    let live = cell
        .cell()?
        .store()
        .evaluate_question(plan, cell.query_context(), |_| Ok(true))
        .map_err(|e| format!("{label} live: {e}"))?;
    let live_val = bucket_decimal_exact(&live, bucket)
        .ok_or_else(|| format!("{label}: missing live W9 bucket {bucket:?}"))?;
    if live_val.canonical() != expected_live {
        return Err(format!(
            "{label}: live cut expected {expected_live}, got {}",
            live_val.canonical()
        ));
    }
    Ok(())
}

fn seed_late_cost_cell(seed: u64) -> Result<(EntityCell, KnowledgeCutoff, QueryContext), String> {
    let mut cell = EntityCell::open(
        &cell_id_for_entity(seed, 88),
        "LE-LATE-COST",
        "EGP",
        "org_xpa_late_cost",
        "prod",
        DEFAULT_CLOCK_MS,
    )?;
    cell.register_book("Late Restatement Entity", "sole_proprietorship")?;
    cell.register_sku("SKU-LATE-0", "dry_goods", "each")?;
    cell.register_store(
        "ST-LATE-1",
        "Late Restatement Store",
        "CUST-1",
        "mall_store",
        Some("MALL-CEN"),
    )?;
    cell.register_warehouse("WH-LATE-1", "Late Restatement Warehouse")?;
    cell.record_unit_cost(
        "SKU-LATE-0",
        "COST-LATE-0-V1",
        "SUP-ATELIER",
        "100",
        "2026-07-01T00:00:00Z",
    )?;
    let init_ev = json!({
        "cost_id": "COST-LATE-0-EV", "sku_code": "SKU-LATE-0", "vendor_code": "ATELIER-01",
        "unit_cost": 100, "ccy": "EGP", "effective_from": "2026-07-01T00:00:00Z",
    })
    .to_string();
    let (_, clean) = cell.ingest_feed(&FeedRow {
        feed_id: COSTS_FEED_ID,
        mapping: COSTS_FEED_ID,
        dataset: "unit_cost",
        source: "synthetic-cost",
        event: "ev-late-cost-init-1",
        record: "COST-LATE-0-EV",
        payload: &init_ev,
    })?;
    if !clean {
        return Err("initial UnitCostEvidence quarantined unexpectedly".to_owned());
    }
    seed_late_cost_w9_position(&mut cell)?;
    let cutoff = KnowledgeCutoff {
        recorded_at: cell.now(),
        frontier: cell.head()?.commits,
    };
    let ctx = cell.query_context();
    Ok((cell, cutoff, ctx))
}

fn seed_late_cost_w9_position(cell: &mut EntityCell) -> Result<(), String> {
    cell.record_costed_lot(
        "LOT-LATE-1",
        "ST-LATE-1",
        "SKU-LATE-0",
        "CUST-1",
        "60",
        "each",
        "100",
        "2026-08-03T09:00:00Z",
    )?;
    cell.record_stock_valuation_cut(
        "CUT-LATE-W9-OPEN",
        "ST-LATE-1",
        "SKU-LATE-0",
        "each",
        "2026-08-31T00:00:00Z",
        "60",
        "6000",
    )?;
    cell.record_costed_sale(
        "SALE-LATE-W9-1",
        "ST-LATE-1",
        "SKU-LATE-0",
        "20",
        "each",
        "3000",
        "100",
        "COST-LATE-0-V1",
        "2026-09-01T12:00:00Z",
    )?;
    cell.update_lot_balance(
        "LOT-LATE-1",
        "ST-LATE-1",
        "SKU-LATE-0",
        "40",
        "20",
        "100",
        "2026-09-02T12:00:00Z",
    )?;
    cell.record_store_count(
        false,
        "ST-LATE-1/SKU-LATE-0/on_hand",
        "ST-LATE-1",
        "SKU-LATE-0",
        "40",
        "each",
        "on_hand",
        "2026-09-02T14:00:00Z",
        "CC-LATE-1",
    )?;
    cell.record_store_kpi(&StoreKpiInput {
        rollup_id: "KPI-LATE-W9",
        store_id: "ST-LATE-1",
        sku_id: "SKU-LATE-0",
        period_week: "2026-08-31",
        unit: "each",
        on_hand_count_id: "ST-LATE-1/SKU-LATE-0/on_hand",
        opening_cut_id: "CUT-LATE-W9-OPEN",
        count_ref: "CC-LATE-1",
        count_as_of: "2026-09-02T14:00:00Z",
        costed_ref: "COST-LATE-0-V1",
        period_start: "2026-08-31T00:00:00Z",
        period_end: "2026-09-06T23:59:59.999999999Z",
        sales_weeks: 1,
        on_hand_qty: "40",
        avg_weekly_sales_qty: "20",
        period_gross_margin: "1000",
        opening_stock_value: "6000",
        closing_stock_value: "4000",
    })?;
    cell.record_inventory_position(
        false,
        "SNAP-LATE-W9",
        "WH-LATE-1",
        "SKU-LATE-0",
        "40",
        "2026-09-02T12:00:00Z",
        "INIT-LATE-W9-1",
    )
}
