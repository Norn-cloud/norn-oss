//! Domain action helpers for [`super::env::EntityCell`] over
//! `registry/packs/supply-lab/` omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).

use std::str::FromStr as _;

use jiff::Timestamp;
use norn_checker::metric::compute::arithmetic::FACTOR;
use norn_ir::{Decimal, RuntimeValue};
use norn_kernel::cell_host::{
    CellCommit, CellHost as _, FactKey, FactMutation, FactWrite, JsonObject,
};
use serde_json::json;

use super::env::{
    COSTS_FEED_ID, COUNTS_FEED_ID, EntityCell, FeedRow, POS_FEED_ID, RECEIPTS_FEED_ID, RetailCell,
};
use super::prng::{decimal_from_scaled, decimal_to_scaled, div_i128};

struct RestatedSaleUpdate {
    store_id: String,
    currency: String,
    sold_at: Timestamp,
    new_gm_scaled: i128,
}

/// Input parameters for recording a verified `supply.StoreCommercialRollup`.
pub struct StoreKpiInput<'a> {
    pub rollup_id: &'a str,
    pub store_id: &'a str,
    pub sku_id: &'a str,
    pub period_week: &'a str,
    pub unit: &'a str,
    pub on_hand_count_id: &'a str,
    pub opening_cut_id: &'a str,
    pub count_ref: &'a str,
    pub count_as_of: &'a str,
    pub costed_ref: &'a str,
    pub period_start: &'a str,
    pub period_end: &'a str,
    pub sales_weeks: i64,
    pub on_hand_qty: &'a str,
    pub avg_weekly_sales_qty: &'a str,
    pub period_gross_margin: &'a str,
    pub opening_stock_value: &'a str,
    pub closing_stock_value: &'a str,
}

impl EntityCell {
    /// Register this cell's single `LegalEntity` book.
    ///
    /// # Errors
    /// Returns an error if registration fails.
    pub fn register_book(&mut self, legal_name: &str, entity_kind: &str) -> Result<(), String> {
        let entity_id = self.entity_id.clone();
        let currency = self.currency.clone();
        self.ok(
            "supply.legal_entity.register",
            "eng:dina",
            json!({
                "entity_id": entity_id,
                "legal_name": legal_name,
                "entity_kind": entity_kind,
                "book_code": format!("BOOK-{entity_id}-{currency}"),
                "functional_currency": currency,
            }),
        )
    }

    /// Register a SKU in this cell.
    ///
    /// # Errors
    /// Returns an error if registration fails.
    pub fn register_sku(&mut self, sku_id: &str, category: &str, uom: &str) -> Result<(), String> {
        self.ok(
            "supply.sku.register",
            "eng:dina",
            json!({
                "sku_id": sku_id,
                "category": category,
                "unit_of_measure": uom,
                "shelf_life_days": 365,
            }),
        )
    }

    /// Register a store owned by this cell's `LegalEntity`.
    ///
    /// # Errors
    /// Returns an error if registration fails.
    pub fn register_store(
        &mut self,
        store_id: &str,
        name: &str,
        custodian_id: &str,
        location_kind: &str,
        mall_code: Option<&str>,
    ) -> Result<(), String> {
        let entity_id = self.entity_id.clone();
        let currency = self.currency.clone();
        self.ok(
            "supply.store.register",
            "eng:dina",
            json!({
                "store_id": store_id,
                "name": name,
                "entity_id": entity_id,
                "custodian_id": custodian_id,
                "location_kind": location_kind,
                "mall_code": mall_code,
                "currency": currency,
            }),
        )
    }

    /// Record a governed SKU `UnitCost` (create-only per SKU in `supply-lab`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    pub fn record_unit_cost(
        &mut self,
        sku_id: &str,
        cost_ref: &str,
        supplier_id: &str,
        unit_cost: &str,
        effective_from: &str,
    ) -> Result<(), String> {
        let entity_id = self.entity_id.clone();
        let currency = self.currency.clone();
        self.ok(
            "supply.unit_cost.record",
            "eng:dina",
            json!({
                "sku_id": sku_id,
                "cost_ref": cost_ref,
                "owner_entity_id": entity_id,
                "supplier_id": supplier_id,
                "unit_cost": unit_cost,
                "currency": currency,
                "effective_from": effective_from,
            }),
        )
    }

    /// Governed atomic in-place correction of an existing `supply.UnitCost`
    /// through `CellHost::commit`, enforcing CAS versions, schema validation,
    /// `UnitCostPositive`, `UnitCostMatchesEntityCurrency`, `PosSaleCostValid`,
    /// `PosSaleMatchesCostRecord`, `StoreCommercialRollupMatchesCost`, and
    /// `LAW-LINK-1`.
    ///
    /// Atomically updates `supply.UnitCost/<sku_id>` together with all linked
    /// costed `supply.PosSale` rows and `supply.StoreCommercialRollup`
    /// `costed_ref` + `period_gross_margin` (GMROI numerator) fields for
    /// `sku_id`, returning the count of restated prior sales.
    ///
    /// # Errors
    /// Returns an error if the existing `UnitCost` is missing, decimal parsing
    /// fails, or `CellHost::commit` refuses any law or CAS check.
    pub fn restate_unit_cost_governed(
        &mut self,
        sku_id: &str,
        new_cost_ref: &str,
        new_unit_cost: &str,
        new_effective_from: &str,
    ) -> Result<usize, String> {
        let new_cost_dec = Decimal::parse(new_unit_cost)
            .map_err(|e| format!("parse restated unit_cost `{new_unit_cost}`: {e}"))?;
        let unit_cost_scaled = decimal_to_scaled(new_cost_dec)?;
        self.tick = self.tick.saturating_add(1_000);
        let now = self.now();
        let has_feeds = !self.source_cursors.is_empty();
        let restated_count = {
            let cell = self.cell_mut()?;
            cell.advance_to(now);

            let cost_key = FactKey::new("supply.UnitCost", sku_id);
            let loaded_cost = cell
                .load(&cost_key)
                .map_err(|e| format!("load UnitCost/{sku_id}: {e}"))?;
            let mut cost_values = loaded_cost
                .values
                .ok_or_else(|| format!("missing existing UnitCost/{sku_id}"))?;
            cost_values.insert(
                "cost_ref".to_owned(),
                RuntimeValue::String(new_cost_ref.to_owned()),
            );
            cost_values.insert("unit_cost".to_owned(), RuntimeValue::Number(new_cost_dec));
            cost_values.insert(
                "effective_from".to_owned(),
                RuntimeValue::String(new_effective_from.to_owned()),
            );
            let mut writes = vec![FactWrite {
                key: cost_key,
                expected: loaded_cost.version,
                mutation: FactMutation::Put {
                    values: cost_values,
                },
            }];

            let (sale_writes, restated_sales) = collect_restated_sale_writes(
                cell,
                sku_id,
                new_cost_ref,
                new_cost_dec,
                unit_cost_scaled,
            )?;
            writes.extend(sale_writes);
            writes.extend(collect_restated_rollup_writes(
                cell,
                sku_id,
                new_cost_ref,
                &restated_sales,
            )?);

            let commit = CellCommit {
                writes,
                ..CellCommit::empty()
            };
            cell.commit(commit)
                .map_err(|e| format!("governed UnitCost restatement for {sku_id}: {e}"))?;
            restated_sales.len()
        };
        if has_feeds {
            self.record_trusted_cut_state();
        }
        Ok(restated_count)
    }

    /// Record a costed `StockLot` omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for governed stock lot"
    )]
    pub fn record_costed_lot(
        &mut self,
        lot_id: &str,
        store_id: &str,
        sku_id: &str,
        custodian_id: &str,
        received_qty: &str,
        unit: &str,
        unit_cost: &str,
        received_at: &str,
    ) -> Result<(), String> {
        let payload = self.costed_lot_payload(
            lot_id,
            store_id,
            sku_id,
            custodian_id,
            received_qty,
            unit,
            unit_cost,
            received_at,
        );
        self.ok("supply.stock_lot.record", "clerk:hana", payload)
    }

    /// Record a costed `StockLot` with an explicit idempotency key (used for
    /// bilateral inter-entity transfer correlation).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields plus transfer idempotency key"
    )]
    pub fn record_costed_lot_keyed(
        &mut self,
        lot_id: &str,
        store_id: &str,
        sku_id: &str,
        custodian_id: &str,
        received_qty: &str,
        unit: &str,
        unit_cost: &str,
        received_at: &str,
        key: &str,
    ) -> Result<(), String> {
        let payload = self.costed_lot_payload(
            lot_id,
            store_id,
            sku_id,
            custodian_id,
            received_qty,
            unit,
            unit_cost,
            received_at,
        );
        self.ok_keyed("supply.stock_lot.record", "clerk:hana", payload, key)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "shared JSON payload builder for governed costed stock lot"
    )]
    fn costed_lot_payload(
        &self,
        lot_id: &str,
        store_id: &str,
        sku_id: &str,
        custodian_id: &str,
        received_qty: &str,
        unit: &str,
        unit_cost: &str,
        received_at: &str,
    ) -> serde_json::Value {
        json!({
            "lot_id": lot_id,
            "store_id": store_id,
            "sku_id": sku_id,
            "owner_entity_id": self.entity_id,
            "custodian_id": custodian_id,
            "received_qty": received_qty,
            "remaining_qty": received_qty,
            "unit": unit,
            "received_at": received_at,
            "as_of": received_at,
            "cost_status": "costed",
            "unit_cost": unit_cost,
            "currency": self.currency,
        })
    }

    /// Record an uncosted `StockLot` omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for uncosted stock lot"
    )]
    pub fn record_uncosted_lot(
        &mut self,
        lot_id: &str,
        store_id: &str,
        sku_id: &str,
        custodian_id: &str,
        received_qty: &str,
        unit: &str,
        received_at: &str,
    ) -> Result<(), String> {
        let entity_id = self.entity_id.clone();
        let currency = self.currency.clone();
        self.ok(
            "supply.stock_lot.record_uncosted",
            "clerk:hana",
            json!({
                "lot_id": lot_id,
                "store_id": store_id,
                "sku_id": sku_id,
                "owner_entity_id": entity_id,
                "custodian_id": custodian_id,
                "received_qty": received_qty,
                "remaining_qty": received_qty,
                "unit": unit,
                "received_at": received_at,
                "as_of": received_at,
                "cost_status": "missing_cost",
                "currency": currency,
            }),
        )
    }

    /// Update a costed `StockLot` balance omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for stock lot balance update"
    )]
    pub fn update_lot_balance(
        &mut self,
        lot_id: &str,
        store_id: &str,
        sku_id: &str,
        remaining_qty: &str,
        depleted_qty: &str,
        unit_cost: &str,
        as_of: &str,
    ) -> Result<(), String> {
        self.ok(
            "supply.stock_lot.update_balance",
            "clerk:hana",
            json!({
                "lot_id": lot_id,
                "store_id": store_id,
                "sku_id": sku_id,
                "remaining_qty": remaining_qty,
                "depleted_qty": depleted_qty,
                "as_of": as_of,
                "unit_cost": unit_cost,
            }),
        )
    }

    /// Record a costed `PosSale` omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for costed POS sale"
    )]
    pub fn record_costed_sale(
        &mut self,
        sale_id: &str,
        store_id: &str,
        sku_id: &str,
        sold_qty: &str,
        unit: &str,
        net_revenue: &str,
        applied_unit_cost: &str,
        costed_ref: &str,
        sold_at: &str,
    ) -> Result<(), String> {
        let payload = self.costed_sale_payload(
            sale_id,
            store_id,
            sku_id,
            sold_qty,
            unit,
            net_revenue,
            applied_unit_cost,
            costed_ref,
            sold_at,
        );
        self.ok("supply.pos_sale.record", "clerk:hana", payload)
    }

    /// Record a costed `PosSale` with an explicit idempotency key (used for
    /// bilateral inter-entity transfer correlation).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields plus transfer idempotency key"
    )]
    pub fn record_costed_sale_keyed(
        &mut self,
        sale_id: &str,
        store_id: &str,
        sku_id: &str,
        sold_qty: &str,
        unit: &str,
        net_revenue: &str,
        applied_unit_cost: &str,
        costed_ref: &str,
        sold_at: &str,
        key: &str,
    ) -> Result<(), String> {
        let payload = self.costed_sale_payload(
            sale_id,
            store_id,
            sku_id,
            sold_qty,
            unit,
            net_revenue,
            applied_unit_cost,
            costed_ref,
            sold_at,
        );
        self.ok_keyed("supply.pos_sale.record", "clerk:hana", payload, key)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "shared JSON payload builder for governed costed POS sale"
    )]
    fn costed_sale_payload(
        &self,
        sale_id: &str,
        store_id: &str,
        sku_id: &str,
        sold_qty: &str,
        unit: &str,
        net_revenue: &str,
        applied_unit_cost: &str,
        costed_ref: &str,
        sold_at: &str,
    ) -> serde_json::Value {
        json!({
            "sale_id": sale_id,
            "store_id": store_id,
            "sku_id": sku_id,
            "sold_qty": sold_qty,
            "unit": unit,
            "net_revenue": net_revenue,
            "applied_unit_cost": applied_unit_cost,
            "cost_status": "costed",
            "costed_ref": costed_ref,
            "currency": self.currency,
            "sold_at": sold_at,
        })
    }

    /// Record an uncosted `PosSale` omitting kernel-derived fields (`ORIGIN-DATAFLOW-1`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for uncosted POS sale"
    )]
    pub fn record_uncosted_sale(
        &mut self,
        sale_id: &str,
        store_id: &str,
        sku_id: &str,
        sold_qty: &str,
        unit: &str,
        net_revenue: &str,
        sold_at: &str,
    ) -> Result<(), String> {
        let currency = self.currency.clone();
        self.ok(
            "supply.pos_sale.record_uncosted",
            "clerk:hana",
            json!({
                "sale_id": sale_id,
                "store_id": store_id,
                "sku_id": sku_id,
                "sold_qty": sold_qty,
                "unit": unit,
                "net_revenue": net_revenue,
                "cost_status": "missing_cost",
                "currency": currency,
                "sold_at": sold_at,
            }),
        )
    }

    /// Record an initial physical `StoreCount` or recount an existing count position.
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for store count"
    )]
    pub fn record_store_count(
        &mut self,
        recount: bool,
        store_count_id: &str,
        store_id: &str,
        sku_id: &str,
        on_hand_qty: &str,
        unit: &str,
        quantity_basis: &str,
        as_of: &str,
        count_ref: &str,
    ) -> Result<(), String> {
        let action = if recount {
            "supply.store_count.recount"
        } else {
            "supply.store_count.record"
        };
        self.ok(
            action,
            "clerk:hana",
            json!({
                "store_count_id": store_count_id,
                "store_id": store_id,
                "sku_id": sku_id,
                "on_hand_qty": on_hand_qty,
                "unit": unit,
                "quantity_basis": quantity_basis,
                "as_of": as_of,
                "count_source": "pos_cycle_count",
                "count_ref": count_ref,
            }),
        )
    }

    /// Record an immutable `supply.StockValuationCut` for `(store_id, sku_id)`.
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for immutable stock valuation cut"
    )]
    pub fn record_stock_valuation_cut(
        &mut self,
        valuation_cut_id: &str,
        store_id: &str,
        sku_id: &str,
        unit: &str,
        valued_at: &str,
        remaining_qty: &str,
        stock_value: &str,
    ) -> Result<(), String> {
        let currency = self.currency.clone();
        self.ok(
            "supply.stock_valuation_cut.record",
            "planner:omar",
            json!({
                "cut_id": valuation_cut_id,
                "store_id": store_id,
                "sku_id": sku_id,
                "unit": unit,
                "currency": currency,
                "cost_status": "costed",
                "book_epoch": "1970-01-01T00:00:00Z",
                "cut_at": valued_at,
                "remaining_qty": remaining_qty,
                "stock_value": stock_value,
            }),
        )
    }

    /// Record a verified `supply.StoreCommercialRollup` omitting kernel-derived fields.
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    pub fn record_store_kpi(&mut self, kpi: &StoreKpiInput<'_>) -> Result<(), String> {
        let payload = self.store_kpi_payload(kpi);
        self.ok("supply.store_kpi.record", "planner:omar", payload)
    }

    /// Refresh an existing `supply.StoreCommercialRollup` in-place (`update_only`).
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    pub fn refresh_store_kpi(&mut self, kpi: &StoreKpiInput<'_>) -> Result<(), String> {
        let payload = self.store_kpi_payload(kpi);
        self.ok("supply.store_kpi.refresh", "planner:omar", payload)
    }

    fn store_kpi_payload(&self, kpi: &StoreKpiInput<'_>) -> serde_json::Value {
        json!({
            "rollup_id": kpi.rollup_id,
            "store_id": kpi.store_id,
            "sku_id": kpi.sku_id,
            "period_week": kpi.period_week,
            "unit": kpi.unit,
            "currency": self.currency,
            "cost_status": "costed",
            "count_status": "verified",
            "on_hand_count_id": kpi.on_hand_count_id,
            "opening_cut_id": kpi.opening_cut_id,
            "count_ref": kpi.count_ref,
            "count_as_of": kpi.count_as_of,
            "costed_ref": kpi.costed_ref,
            "book_epoch": "1970-01-01T00:00:00Z",
            "period_start": kpi.period_start,
            "period_end": kpi.period_end,
            "sales_weeks": kpi.sales_weeks,
            "on_hand_qty": kpi.on_hand_qty,
            "avg_weekly_sales_qty": kpi.avg_weekly_sales_qty,
            "period_gross_margin": kpi.period_gross_margin,
            "opening_stock_value": kpi.opening_stock_value,
            "closing_stock_value": kpi.closing_stock_value,
        })
    }

    /// Register a `supply.Warehouse` in this cell.
    ///
    /// # Errors
    /// Returns an error if registration fails.
    pub fn register_warehouse(&mut self, warehouse_id: &str, name: &str) -> Result<(), String> {
        self.ok(
            "supply.warehouse.register",
            "eng:dina",
            json!({
                "warehouse_id": warehouse_id,
                "name": name,
                "region": "delta",
                "latitude": "30.044400",
                "longitude": "31.235700",
            }),
        )
    }

    /// Open (`create_only`) or audit-restate (`update_only`) an existing
    /// `supply.InventorySnapshot` position.
    ///
    /// # Errors
    /// Returns an error if the action refuses.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit domain fields for inventory position open/restate"
    )]
    pub fn record_inventory_position(
        &mut self,
        restate: bool,
        snapshot_id: &str,
        warehouse_id: &str,
        sku_id: &str,
        on_hand_qty: &str,
        as_of: &str,
        count_ref: &str,
    ) -> Result<(), String> {
        let (action, actor, source) = if restate {
            ("supply.position.restate", "ops:omar", "audit")
        } else {
            ("supply.position.open", "clerk:hana", "wms_scan")
        };
        self.ok(
            action,
            actor,
            json!({
                "snapshot_id": snapshot_id,
                "warehouse_id": warehouse_id,
                "sku_id": sku_id,
                "on_hand_qty": on_hand_qty,
                "unit": "each",
                "quantity_basis": "on_hand",
                "as_of": as_of,
                "count_source": source,
                "count_ref": count_ref,
            }),
        )
    }

    /// Ingest one clean baseline row per required feed (`pos_sales`, `store_counts`,
    /// `retail_receipts`, `unit_costs`) so durable cursors and watermarks are initialized.
    ///
    /// # Errors
    /// Returns an error if any baseline feed row fails ingestion or quarantines.
    pub fn ingest_baseline_feeds(
        &mut self,
        store_id: &str,
        sku_id: &str,
        unit_cost: &str,
        sold_at: &str,
        tag: &str,
    ) -> Result<(), String> {
        let rows =
            baseline_feed_payloads(&self.currency, store_id, sku_id, unit_cost, sold_at, tag);
        for (feed, dataset, source, event, record, payload) in &rows {
            let (_, clean) = self.ingest_feed(&FeedRow {
                feed_id: feed,
                mapping: feed,
                dataset,
                source,
                event,
                record,
                payload,
            })?;
            if !clean {
                return Err(format!(
                    "baseline feed {feed}/{record} quarantined unexpectedly"
                ));
            }
        }
        Ok(())
    }
}

const RESTATE_SCAN_PAGE_SIZE: usize = 1_000;

fn collect_restated_sale_writes(
    cell: &RetailCell,
    sku_id: &str,
    new_cost_ref: &str,
    new_cost_dec: Decimal,
    unit_cost_scaled: i128,
) -> Result<(Vec<FactWrite>, Vec<RestatedSaleUpdate>), String> {
    let sales = super::layer2_restatements::scan_all_objects_paged(
        cell,
        "main",
        "supply.PosSale",
        RESTATE_SCAN_PAGE_SIZE,
    )?;
    let mut writes = Vec::new();
    let mut updates = Vec::new();
    for row in sales {
        if !matches!(row.values.get("sku_id"), Some(RuntimeValue::String(s)) if s == sku_id)
            || !matches!(row.values.get("cost_status"), Some(RuntimeValue::String(s)) if s == "costed")
        {
            continue;
        }
        let sale_key = FactKey::new("supply.PosSale", &row.id);
        let loaded = cell
            .load(&sale_key)
            .map_err(|e| format!("load PosSale/{}: {e}", row.id))?;
        let mut values = loaded
            .values
            .ok_or_else(|| format!("missing PosSale/{}", row.id))?;
        let store_id = extract_str_field(&values, "store_id", &row.id)?;
        let currency = extract_str_field(&values, "currency", &row.id)?;
        let sold_at = parse_ts(&extract_str_field(&values, "sold_at", &row.id)?, &row.id)?;
        let sold_qty_scaled = decimal_to_scaled(extract_dec_field(&values, "sold_qty", &row.id)?)?;
        let net_rev_scaled =
            decimal_to_scaled(extract_dec_field(&values, "net_revenue", &row.id)?)?;
        let cogs_product = sold_qty_scaled
            .checked_mul(unit_cost_scaled)
            .ok_or("restated sale COGS overflow")?;
        let new_cogs_scaled = div_i128(cogs_product, FACTOR);
        let new_gm_scaled = net_rev_scaled
            .checked_sub(new_cogs_scaled)
            .ok_or("restated sale gross margin underflow")?;
        values.insert(
            "applied_unit_cost".to_owned(),
            RuntimeValue::Number(new_cost_dec),
        );
        values.insert(
            "costed_ref".to_owned(),
            RuntimeValue::String(new_cost_ref.to_owned()),
        );
        values.insert(
            "cogs_amount".to_owned(),
            RuntimeValue::Number(decimal_from_scaled(new_cogs_scaled)?),
        );
        values.insert(
            "gross_margin".to_owned(),
            RuntimeValue::Number(decimal_from_scaled(new_gm_scaled)?),
        );
        writes.push(FactWrite {
            key: sale_key,
            expected: loaded.version,
            mutation: FactMutation::Put { values },
        });
        updates.push(RestatedSaleUpdate {
            store_id,
            currency,
            sold_at,
            new_gm_scaled,
        });
    }
    Ok((writes, updates))
}

fn collect_restated_rollup_writes(
    cell: &RetailCell,
    sku_id: &str,
    new_cost_ref: &str,
    restated_sales: &[RestatedSaleUpdate],
) -> Result<Vec<FactWrite>, String> {
    let rollups = super::layer2_restatements::scan_all_objects_paged(
        cell,
        "main",
        "supply.StoreCommercialRollup",
        RESTATE_SCAN_PAGE_SIZE,
    )?;
    let mut writes = Vec::new();
    for row in rollups {
        if !matches!(row.values.get("sku_id"), Some(RuntimeValue::String(s)) if s == sku_id)
            || !matches!(row.values.get("cost_status"), Some(RuntimeValue::String(s)) if s == "costed")
        {
            continue;
        }
        let kpi_key = FactKey::new("supply.StoreCommercialRollup", &row.id);
        let loaded = cell
            .load(&kpi_key)
            .map_err(|e| format!("load StoreCommercialRollup/{}: {e}", row.id))?;
        let mut values = loaded
            .values
            .ok_or_else(|| format!("missing StoreCommercialRollup/{}", row.id))?;
        let store_id = extract_str_field(&values, "store_id", &row.id)?;
        let currency = extract_str_field(&values, "currency", &row.id)?;
        let start_ts = parse_ts(
            &extract_str_field(&values, "period_start", &row.id)?,
            &row.id,
        )?;
        let end_ts = parse_ts(&extract_str_field(&values, "period_end", &row.id)?, &row.id)?;
        let mut new_gm_scaled: i128 = 0;
        for sale in restated_sales {
            if sale.store_id == store_id
                && sale.currency == currency
                && sale.sold_at >= start_ts
                && sale.sold_at <= end_ts
            {
                new_gm_scaled = new_gm_scaled
                    .checked_add(sale.new_gm_scaled)
                    .ok_or("restated rollup period_gross_margin overflow")?;
            }
        }
        values.insert(
            "costed_ref".to_owned(),
            RuntimeValue::String(new_cost_ref.to_owned()),
        );
        values.insert(
            "period_gross_margin".to_owned(),
            RuntimeValue::Number(decimal_from_scaled(new_gm_scaled)?),
        );
        writes.push(FactWrite {
            key: kpi_key,
            expected: loaded.version,
            mutation: FactMutation::Put { values },
        });
    }
    Ok(writes)
}

fn parse_ts(raw: &str, id: &str) -> Result<Timestamp, String> {
    Timestamp::from_str(raw).map_err(|e| format!("{id}: parse timestamp `{raw}`: {e}"))
}

fn extract_str_field(values: &JsonObject, field: &str, id: &str) -> Result<String, String> {
    match values.get(field) {
        Some(RuntimeValue::String(s)) => Ok(s.clone()),
        other => Err(format!("{id}: expected string `{field}`, got {other:?}")),
    }
}

fn extract_dec_field(values: &JsonObject, field: &str, id: &str) -> Result<Decimal, String> {
    match values.get(field) {
        Some(RuntimeValue::Number(d)) => Ok(*d),
        other => Err(format!("{id}: expected decimal `{field}`, got {other:?}")),
    }
}

type BaselineFeedRow = (
    &'static str,
    &'static str,
    &'static str,
    String,
    String,
    String,
);

fn baseline_feed_payloads(
    ccy: &str,
    store_id: &str,
    sku_id: &str,
    unit_cost: &str,
    sold_at: &str,
    tag: &str,
) -> [BaselineFeedRow; 4] {
    [
        (
            POS_FEED_ID, "pos_sale_line", "synthetic-pos",
            format!("ev-pos-base-{tag}"), format!("POS-BASE-{tag}"),
            json!({"pos_line_id": format!("POS-BASE-{tag}"), "branch_code": store_id, "barcode_sku": sku_id, "qty": 2, "uom": "PCS", "net_amount": 400, "ccy": ccy, "sold_at": sold_at}).to_string(),
        ),
        (
            COUNTS_FEED_ID, "store_count", "synthetic-store-count",
            format!("ev-cnt-base-{tag}"), format!("CNT-BASE-{tag}"),
            json!({"count_id": format!("CNT-BASE-{tag}"), "store_code": store_id, "sku_code": sku_id, "counted_qty": 20, "uom": "PCS", "basis": "on_hand", "counted_at": sold_at}).to_string(),
        ),
        (
            RECEIPTS_FEED_ID, "retail_receipt", "synthetic-retail-receipt",
            format!("ev-rcpt-base-{tag}"), format!("RCPT-BASE-{tag}"),
            json!({"receipt_line_id": format!("RCPT-BASE-{tag}"), "store_code": store_id, "sku_code": sku_id, "vendor_code": "ATELIER-01", "received_qty": 25, "damaged_qty": 0, "uom": "PCS", "unit_cost": unit_cost, "ccy": ccy, "received_at": sold_at}).to_string(),
        ),
        (
            COSTS_FEED_ID, "unit_cost", "synthetic-cost",
            format!("ev-cost-base-{tag}"), format!("COST-BASE-{tag}"),
            json!({"cost_id": format!("COST-BASE-{tag}"), "sku_code": sku_id, "vendor_code": "ATELIER-01", "unit_cost": unit_cost, "ccy": ccy, "effective_from": "2026-07-01T00:00:00Z"}).to_string(),
        ),
    ]
}
