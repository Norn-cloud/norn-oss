//! Layer 1 — Structural & Formal Invariants for Whole-Business xP&A:
//!
//! 1. **Exact decimal & unit-partition algebra (`METRIC-UNIT-PARTITION-1`):**
//!    checker refusals (`mixed_currency`, `mixed_unit`), checked 6-decimal `i128`
//!    arithmetic verified against an independent integer oracle, ratio-of-sums vs
//!    average-of-ratios separation, and real governed cell KPI evaluation
//!    (`gross_margin_rate`, `sell_through`, `WOS`, `GMROI`).
//! 2. **Temporal & grain laws:** canonical UTC ISO-week Monday binding
//!    (`period_week` <-> `period_end`), snapshot evidence cutoffs, and bitemporal
//!    restatement preservation (`ASOF-KNOWLEDGE-1` + `CellError::TemporalLeakage`)
//!    without freezing future recounts.
//!
//! Single-book & multi-entity `OperatingGroup` ladder checks live in
//! [`super::layer1_operating_group`].

use std::collections::BTreeSet;

use norn_cell::{CellError, KnowledgeCutoff};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::codes as metric_codes;
use norn_checker::metric::compute;
use norn_checker::metric::compute::arithmetic::ratio;
use norn_checker::metric::derive::derive_metric_space;
use norn_ir::{ArtifactEnvelope, LawRoot, QuestionIR};
use serde_json::json;

use super::actions::StoreKpiInput;
use super::cuts::{bucket_decimal_exact, cell_id_for_entity};
use super::env::{DEFAULT_CLOCK_MS, EntityCell, RetailPack, retail_pack};
use super::prng::{
    PRIMARY_SEED, SplitMix64, decimal_from_scaled, decimal_to_scaled, div_i128,
    exact_ratio_of_sums, independent_ratio_scaled, scaled, week_monday_iso,
};

/// Layer 1A: Verify `METRIC-UNIT-PARTITION-1`, checked exact decimal algebra
/// against an independent integer oracle, and real governed KPI ratio-of-sums
/// evaluation inside a live cell.
///
/// # Errors
/// Returns an error if any structural invariant or refusal fails.
pub fn verify_decimal_and_unit_partition_laws() -> Result<(), String> {
    verify_unit_partition_checker_refusals()?;
    verify_checked_decimal_and_ratio_algebra()?;
    verify_governed_cell_kpi_ratio_of_sums()
}

fn verify_unit_partition_checker_refusals() -> Result<(), String> {
    let pack = retail_pack()?;
    let registry = BTreeSet::new();
    for (question, dim_prop) in [
        ("supply.retail.store_revenue_weekly", "currency"),
        ("supply.retail.store_sales_weekly", "unit"),
    ] {
        let mut ir = RetailPack::retail_question_ir(question)?;
        let space = derive_metric_space(
            &ScopedView::uniform(&pack.pool, &registry),
            &LawRoot::Entity(ir.object_set.as_str().to_owned()),
        )
        .map_err(|e| format!("derive metric space for {question}: {e:?}"))?;
        let admitted = space
            .admit(&ir, 200)
            .map_err(|e| format!("admit baseline {question}: {e:?}"))?;
        ir.dimensions
            .retain(|dim| dim.path.property.as_str() != dim_prop);
        let findings = compute::admit(admitted.definitions(), &ir, space.catalog(), 200)
            .err()
            .ok_or_else(|| format!("unpartitioned {dim_prop} question MUST refuse"))?;
        if !findings
            .iter()
            .any(|finding| finding.code.as_str() == metric_codes::MIXED_UNIT)
        {
            return Err(format!(
                "{question}: expected {}, got: {findings:?}",
                metric_codes::MIXED_UNIT
            ));
        }
        let restored = space
            .admit(&ir, 200)
            .map_err(|e| format!("MetricSpace::admit restore {question}: {e:?}"))?;
        if !restored
            .question()
            .dimensions
            .iter()
            .any(|dim| dim.path.property.as_str() == dim_prop)
        {
            return Err(format!(
                "{question}: MetricSpace::admit did not restore {dim_prop} partition"
            ));
        }
    }
    verify_currency_source_mixed_currency_refusal()
}

fn verify_currency_source_mixed_currency_refusal() -> Result<(), String> {
    let payment: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "xpa.MultiCurrencySale.entity",
        "kind": "entity",
        "namespace": "xpa",
        "name": "xpa.MultiCurrencySale.entity",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": {"source": "system"},
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "xpa.MultiCurrencySale",
                "links": [],
                "properties": [
                    {"id": "sold_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                    {
                        "id": "amount",
                        "type": {
                            "kind": "decimal",
                            "scale": 6,
                            "additivity": {"kind": "additive"},
                            "currencySource": {"property": "currency"},
                        },
                    },
                    {
                        "id": "currency",
                        "type": {
                            "kind": "enum",
                            "values": [{"value": "EGP"}, {"value": "USD"}, {"value": "EUR"}],
                        },
                    },
                ],
            },
        },
    }))
    .map_err(|e| format!("decode currency-source fixture: {e}"))?;
    let registry = BTreeSet::new();
    let space = derive_metric_space(
        &ScopedView::uniform(std::slice::from_ref(&payment), &registry),
        &LawRoot::Entity("xpa.MultiCurrencySale".to_owned()),
    )
    .map_err(|e| format!("derive currency-source space: {e:?}"))?;
    let metric = space
        .candidates()
        .iter()
        .find(|candidate| candidate.definition.type_params.expr.as_deref() == Some("amount"))
        .ok_or("missing derived currency-source amount candidate")?;
    let unpartitioned: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1",
        "name": "xpa.unpartitioned_currency_sale",
        "objectSet": "xpa.MultiCurrencySale",
        "aggregate": [{"metric": metric.definition.name}],
        "groupBy": [{"path": {"property": "sold_at"}, "grain": "week"}],
        "filter": [],
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-10-26T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 60_000},
    }))
    .map_err(|e| format!("decode unpartitioned currency question: {e}"))?;
    let findings = compute::admit(
        std::slice::from_ref(&metric.definition),
        &unpartitioned,
        space.catalog(),
        200,
    )
    .err()
    .ok_or("unpartitioned currencySource question MUST refuse")?;
    if !findings
        .iter()
        .any(|finding| finding.code.as_str() == metric_codes::MIXED_CURRENCY)
    {
        return Err(format!(
            "expected {}, got: {findings:?}",
            metric_codes::MIXED_CURRENCY
        ));
    }
    Ok(())
}

fn verify_checked_decimal_and_ratio_algebra() -> Result<(), String> {
    let mut rng = SplitMix64::new(PRIMARY_SEED);
    for _ in 0..64 {
        let primary_revenue = scaled(i128::from(rng.range_u64(100, 10_000)));
        let secondary_revenue = scaled(i128::from(rng.range_u64(100, 10_000)));
        let primary_cogs =
            div_i128(primary_revenue, 4).saturating_mul(i128::from(rng.range_u64(1, 3)));
        let secondary_cogs =
            div_i128(secondary_revenue, 5).saturating_mul(i128::from(rng.range_u64(1, 4)));
        let sum_gm = primary_revenue
            .checked_sub(primary_cogs)
            .and_then(|first_gm| {
                secondary_revenue
                    .checked_sub(secondary_cogs)
                    .and_then(|second_gm| first_gm.checked_add(second_gm))
            })
            .ok_or("checked margin overflow")?;
        let sum_rev = primary_revenue
            .checked_add(secondary_revenue)
            .ok_or("checked revenue overflow")?;
        let engine_scaled = ratio(sum_gm, sum_rev).ok_or("engine ratio returned None")?;
        let oracle_scaled =
            independent_ratio_scaled(sum_gm, sum_rev).ok_or("independent oracle returned None")?;
        if engine_scaled != oracle_scaled {
            return Err(format!(
                "ratio oracle divergence: engine={engine_scaled} oracle={oracle_scaled}"
            ));
        }
        let exact_dec = exact_ratio_of_sums(sum_gm, sum_rev)?.ok_or("expected exact ratio")?;
        if exact_dec != decimal_from_scaled(oracle_scaled)? {
            return Err(format!("exact_ratio_of_sums mismatch: {exact_dec:?}"));
        }
        if sum_gm.checked_neg().and_then(|neg| sum_gm.checked_add(neg)) != Some(0) {
            return Err("exact additive inverse failed".to_owned());
        }
        if exact_ratio_of_sums(sum_gm, 0)?.is_some() || ratio(sum_gm, 0).is_some() {
            return Err("zero denominator must return None".to_owned());
        }
        if decimal_to_scaled(decimal_from_scaled(sum_gm)?)? != sum_gm {
            return Err("decimal_from_scaled round-trip mismatch".to_owned());
        }
    }

    let checks = [
        (scaled(2_400), scaled(3_800), "0.631579", "GM rate"),
        (scaled(60), scaled(10), "6", "WOS"),
        (scaled(5_000), scaled(8_000), "0.625", "GMROI"),
        (scaled(40), scaled(100), "0.4", "sell-through"),
        (1, 128, "0.007813", "half-away-from-zero +"),
        (-1, 128, "-0.007813", "half-away-from-zero -"),
    ];
    for (numerator, denominator, expected_str, label) in checks {
        let got = exact_ratio_of_sums(numerator, denominator)?
            .ok_or_else(|| format!("expected {label}"))?
            .canonical();
        let oracle_dec = decimal_from_scaled(
            independent_ratio_scaled(numerator, denominator)
                .ok_or_else(|| format!("oracle none for {label}"))?,
        )?
        .canonical();
        if got != expected_str || oracle_dec != expected_str {
            return Err(format!(
                "{label}: expected {expected_str}, got engine={got}, oracle={oracle_dec}"
            ));
        }
    }
    Ok(())
}

fn verify_governed_cell_kpi_ratio_of_sums() -> Result<(), String> {
    let book = seed_kpi_ratio_book()?;
    assert_cell_kpi_matches_oracle(
        &book,
        "supply.retail.store_gross_margin_rate_weekly",
        &["EGP", "ST-KPI-1", "costed", "2026-08-31"],
        scaled(2_000),
        scaled(4_000),
        "0.5",
    )?;
    assert_cell_kpi_matches_oracle(
        &book,
        "supply.retail.store_sell_through_weekly",
        &["each", "ST-KPI-1"],
        scaled(20),
        scaled(100),
        "0.2",
    )?;
    assert_cell_kpi_matches_oracle(
        &book,
        "supply.retail.store_weeks_of_supply_weekly",
        &["each", "ST-KPI-1", "SKU-KPI-1", "2026-08-31"],
        scaled(80),
        scaled(20),
        "4",
    )?;
    assert_cell_kpi_matches_oracle(
        &book,
        "supply.retail.store_gmroi_weekly",
        &["EGP", "ST-KPI-1", "SKU-KPI-1", "2026-08-31"],
        scaled(2_000),
        scaled(9_000),
        "0.222222",
    )
}

fn seed_kpi_ratio_book() -> Result<EntityCell, String> {
    let mut book = EntityCell::open(
        &cell_id_for_entity(PRIMARY_SEED, 7),
        "LE-KPI-L1",
        "EGP",
        "org_xpa_kpi_l1",
        "prod",
        DEFAULT_CLOCK_MS,
    )?;
    book.register_book("KPI Ratio Law Entity", "sole_proprietorship")?;
    book.register_sku("SKU-KPI-1", "dry_goods", "each")?;
    book.register_store(
        "ST-KPI-1",
        "KPI Store",
        "CUST-1",
        "mall_store",
        Some("MALL-CEN"),
    )?;
    book.record_unit_cost(
        "SKU-KPI-1",
        "COST-KPI-1",
        "SUP-1",
        "100",
        "2026-07-01T00:00:00Z",
    )?;
    book.record_costed_lot(
        "LOT-KPI-1",
        "ST-KPI-1",
        "SKU-KPI-1",
        "CUST-1",
        "100",
        "each",
        "100",
        "2026-08-03T09:00:00Z",
    )?;
    book.record_stock_valuation_cut(
        "CUT-KPI-OPEN",
        "ST-KPI-1",
        "SKU-KPI-1",
        "each",
        "2026-08-31T00:00:00Z",
        "100",
        "10000",
    )?;
    seed_kpi_ratio_sales_and_rollup(&mut book)?;
    Ok(book)
}

fn seed_kpi_ratio_sales_and_rollup(book: &mut EntityCell) -> Result<(), String> {
    // Unequal weights: sale 1 GM rate = 0.2; sale 2 GM rate = 0.6 -> ratio-of-sums = 0.5.
    book.record_costed_sale(
        "SALE-KPI-1",
        "ST-KPI-1",
        "SKU-KPI-1",
        "8",
        "each",
        "1000",
        "100",
        "COST-KPI-1",
        "2026-09-01T12:00:00Z",
    )?;
    book.record_costed_sale(
        "SALE-KPI-2",
        "ST-KPI-1",
        "SKU-KPI-1",
        "12",
        "each",
        "3000",
        "100",
        "COST-KPI-1",
        "2026-09-03T12:00:00Z",
    )?;
    book.update_lot_balance(
        "LOT-KPI-1",
        "ST-KPI-1",
        "SKU-KPI-1",
        "80",
        "20",
        "100",
        "2026-09-04T18:00:00Z",
    )?;
    book.record_store_count(
        false,
        "ST-KPI-1/SKU-KPI-1/on_hand",
        "ST-KPI-1",
        "SKU-KPI-1",
        "80",
        "each",
        "on_hand",
        "2026-09-05T10:00:00Z",
        "CC-KPI-1",
    )?;
    book.record_store_kpi(&StoreKpiInput {
        rollup_id: "KPI-L1-W9",
        store_id: "ST-KPI-1",
        sku_id: "SKU-KPI-1",
        period_week: "2026-08-31",
        unit: "each",
        on_hand_count_id: "ST-KPI-1/SKU-KPI-1/on_hand",
        opening_cut_id: "CUT-KPI-OPEN",
        count_ref: "CC-KPI-1",
        count_as_of: "2026-09-05T10:00:00Z",
        costed_ref: "COST-KPI-1",
        period_start: "2026-08-31T00:00:00Z",
        period_end: "2026-09-06T23:59:59.999999999Z",
        sales_weeks: 1,
        on_hand_qty: "80",
        avg_weekly_sales_qty: "20",
        period_gross_margin: "2000",
        opening_stock_value: "10000",
        closing_stock_value: "8000",
    })
}

fn assert_cell_kpi_matches_oracle(
    book: &EntityCell,
    question: &str,
    bucket: &[&str],
    numerator_scaled: i128,
    denominator_scaled: i128,
    expected_text: &str,
) -> Result<(), String> {
    let actual = bucket_decimal_exact(&book.answer(question)?, bucket)
        .ok_or_else(|| format!("{question}: missing bucket {bucket:?}"))?;
    let oracle_scaled = independent_ratio_scaled(numerator_scaled, denominator_scaled)
        .ok_or("independent oracle None")?;
    let oracle_dec = decimal_from_scaled(oracle_scaled)?;
    if actual != oracle_dec || actual.canonical() != expected_text {
        return Err(format!(
            "{question}: actual={} oracle={} expected={expected_text}",
            actual.canonical(),
            oracle_dec.canonical()
        ));
    }
    Ok(())
}

/// Layer 1B: Verify temporal & grain laws (ISO-week Monday binding, snapshot
/// evidence cutoffs, future-cost refusal, and `ASOF-KNOWLEDGE-1` bitemporal
/// restatement preservation without freezing future recounts).
///
/// # Errors
/// Returns an error if any temporal or bitemporal invariant fails.
pub fn verify_temporal_grain_and_bitemporal_laws() -> Result<(), String> {
    let mut book = seed_temporal_book()?;
    let prior_cutoff = KnowledgeCutoff {
        recorded_at: book.now(),
        frontier: book.head()?.commits,
    };
    book.record_store_count(
        false,
        "ST-T1/SKU-A/on_hand",
        "ST-T1",
        "SKU-A",
        "40",
        "each",
        "on_hand",
        "2026-09-04T15:00:00Z",
        "CC-OH-1",
    )?;
    verify_rollup_temporal_and_cutoff_laws(&mut book)?;
    verify_bitemporal_recount_preservation(&mut book, prior_cutoff)
}

fn seed_temporal_book() -> Result<EntityCell, String> {
    let mut book = EntityCell::open(
        &cell_id_for_entity(PRIMARY_SEED, 0),
        "LE-TEMP",
        "EGP",
        "org_xpa_temp",
        "prod",
        DEFAULT_CLOCK_MS,
    )?;
    book.register_book("Temporal Law Entity", "sole_proprietorship")?;
    book.register_sku("SKU-A", "dry_goods", "each")?;
    book.register_sku("SKU-FUTURE", "dry_goods", "each")?;
    book.register_store(
        "ST-T1",
        "Temporal Flagship",
        "CUST-1",
        "mall_store",
        Some("MALL-CEN"),
    )?;
    book.record_unit_cost("SKU-A", "COST-A-1", "SUP-1", "100", "2026-07-01T00:00:00Z")?;
    book.record_unit_cost(
        "SKU-FUTURE",
        "COST-FUT-1",
        "SUP-1",
        "50",
        "2026-10-01T00:00:00Z",
    )?;
    let (code, msg) = book.refused(
        "supply.pos_sale.record",
        "clerk:hana",
        json!({
            "sale_id": "SALE-FUT-COST", "store_id": "ST-T1", "sku_id": "SKU-FUTURE",
            "sold_qty": "2", "unit": "each", "net_revenue": "200",
            "applied_unit_cost": "50", "cost_status": "costed",
            "costed_ref": "COST-FUT-1", "currency": "EGP", "sold_at": "2026-09-01T10:00:00Z",
        }),
    )?;
    if code != "core.laws.violated" || !msg.contains("sale_matches_cost_record") {
        return Err(format!("future-effective cost must refuse: {code} {msg}"));
    }
    book.record_costed_lot(
        "LOT-T1",
        "ST-T1",
        "SKU-A",
        "CUST-1",
        "50",
        "each",
        "100",
        "2026-08-03T09:00:00Z",
    )?;
    book.record_stock_valuation_cut(
        "CUT-T1-W6",
        "ST-T1",
        "SKU-A",
        "each",
        "2026-08-31T00:00:00Z",
        "50",
        "5000",
    )?;
    book.update_lot_balance(
        "LOT-T1",
        "ST-T1",
        "SKU-A",
        "40",
        "10",
        "100",
        "2026-09-04T12:00:00Z",
    )?;
    book.record_costed_sale(
        "SALE-T1-W9",
        "ST-T1",
        "SKU-A",
        "10",
        "each",
        "2000",
        "100",
        "COST-A-1",
        "2026-09-02T12:00:00Z",
    )?;
    book.record_store_count(
        false,
        "ST-T1/SKU-A/available",
        "ST-T1",
        "SKU-A",
        "38",
        "each",
        "available",
        "2026-09-04T10:00:00Z",
        "CC-K1",
    )?;
    Ok(book)
}

fn verify_rollup_temporal_and_cutoff_laws(book: &mut EntityCell) -> Result<(), String> {
    let monday_w9 = week_monday_iso(8)?;
    let make_rollup = |id: &str, period_week: &str, count_as_of: &str| {
        json!({
            "rollup_id": id, "store_id": "ST-T1", "sku_id": "SKU-A",
            "period_week": period_week, "unit": "each", "currency": "EGP",
            "cost_status": "costed", "count_status": "verified",
            "on_hand_count_id": "ST-T1/SKU-A/on_hand", "opening_cut_id": "CUT-T1-W6",
            "count_ref": "CC-OH-1", "count_as_of": count_as_of,
            "costed_ref": "COST-A-1", "book_epoch": "1970-01-01T00:00:00Z",
            "period_start": "2026-08-31T00:00:00Z", "period_end": "2026-09-05T18:00:00Z",
            "sales_weeks": 1, "on_hand_qty": "40", "avg_weekly_sales_qty": "10",
            "period_gross_margin": "1000", "opening_stock_value": "5000",
            "closing_stock_value": "4000",
        })
    };
    let (bad_week, _) = book.refused(
        "supply.store_kpi.record",
        "planner:omar",
        make_rollup("KPI-BAD-WEEK", "2026-09-01", "2026-09-04T15:00:00Z"),
    )?;
    if bad_week != "action.precondition_failed" {
        return Err(format!(
            "misaligned period_week must refuse, got {bad_week}"
        ));
    }
    let (bad_cutoff, _) = book.refused(
        "supply.store_kpi.record",
        "planner:omar",
        make_rollup("KPI-BAD-CUTOFF", &monday_w9, "2026-09-05T10:00:00Z"),
    )?;
    if bad_cutoff != "action.precondition_failed" {
        return Err(format!(
            "mismatched count_as_of must refuse, got {bad_cutoff}"
        ));
    }
    book.ok(
        "supply.store_kpi.record",
        "planner:omar",
        make_rollup("KPI-T1-W9", &monday_w9, "2026-09-04T15:00:00Z"),
    )
}

fn verify_bitemporal_recount_preservation(
    book: &mut EntityCell,
    prior_cutoff: KnowledgeCutoff,
) -> Result<(), String> {
    book.record_store_count(
        true,
        "ST-T1/SKU-A/available",
        "ST-T1",
        "SKU-A",
        "35",
        "each",
        "available",
        "2026-09-05T12:00:00Z",
        "CC-K2",
    )?;
    let recounted_cutoff = KnowledgeCutoff {
        recorded_at: book.now(),
        frontier: book.head()?.commits,
    };
    let avail_plan = book
        .pack
        .retail_question("supply.retail.store_availability_weekly")?;
    let live_val = bucket_decimal_exact(
        &book.answer("supply.retail.store_availability_weekly")?,
        &["each", "ST-T1", "2026-08-31"],
    )
    .ok_or("missing live availability")?;
    if live_val.canonical() != "35" {
        return Err(format!("expected live availability 35, got {live_val}"));
    }

    let mut prior_ctx = book.query_context();
    prior_ctx.now_ms = prior_cutoff.recorded_at.as_millis();
    let hist = book
        .cell()?
        .store()
        .evaluate_question_known_at(&avail_plan, prior_ctx.clone(), prior_cutoff, |_| Ok(true))
        .map_err(|e| format!("evaluate_question_known_at prior_cutoff: {e}"))?;
    let hist_val = bucket_decimal_exact(&hist.result, &["each", "ST-T1", "2026-08-31"])
        .ok_or("missing prior historical availability")?;
    if hist_val.canonical() != "38" {
        return Err(format!(
            "ASOF-KNOWLEDGE-1 violated: expected prior availability 38, got {hist_val}"
        ));
    }

    let leak_cutoff = KnowledgeCutoff {
        recorded_at: prior_cutoff.recorded_at,
        frontier: recounted_cutoff.frontier,
    };
    let leak_res = book.cell()?.store().evaluate_question_known_at(
        &avail_plan,
        prior_ctx,
        leak_cutoff,
        |_| Ok(true),
    );
    if !matches!(leak_res, Err(CellError::TemporalLeakage)) {
        return Err(format!(
            "expected CellError::TemporalLeakage on future frontier, got {leak_res:?}"
        ));
    }
    Ok(())
}
