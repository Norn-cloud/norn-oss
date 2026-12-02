//! Test-harness 4-tier `OperatingGroup` reporting projection model (`sampled`).
//!
//! Projects independent legal-entity cell cuts (`READ-LOCAL-1`) through four
//! explicit, fail-closed reporting tiers:
//! 1. `side_by_side` (native currencies, read-only, non-consolidated)
//! 2. `fx_translated` (pinned as-of FX rate table required)
//! 3. `inter_entity_netted` (bilateral matched `main` commit [`ExportRecord`]s
//!    cryptographically verified via [`verify_main_export_record`], verified
//!    against the owning cell's ledger at `commit_seq`, bound to a shared
//!    committed transfer identity on BOTH seller and buyer legs, and guarded
//!    against leg replay/reuse via a `BTreeSet` of seen leg keys)
//! 4. `statutory_consolidated` (auditor close approval bound to the canonical
//!    `Norn1` elimination journal pin over authenticated cuts and transfer legs)
//!
//! Every entity revenue total is re-verified directly against the owning cell's
//! ledger at `cut_revision` via `evaluate_question_known_at` — mutated rows,
//! forged pins, or mismatched cuts are refused fail-closed.
//!
//! **Honest evidence note:** Production `OperatingGroup` consolidation kernel
//! and pack seams are `unknown` / pending S4. This module is a `sampled`
//! test-harness projection model over real `CellCutSnapshot`s and real `main`
//! commit export records.

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::KnowledgeCutoff;
use norn_cell::combined_view::CellCutSnapshot;
use norn_cell::compute::lineage::{
    keyed_finding_handle, keyed_revision_handle, lineage_handle_matches,
};
use norn_cell::compute::{QueryContext, QueryResult};
use norn_cell::export::ExportRecord;
use norn_cell::system::GENESIS_HASH;
use norn_ir::Decimal;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_ir::cell_id::CellId;
use norn_kernel::LogicalTime;
use norn_kernel::read_envelope::{
    AuthorityPin, Completeness, DefinitionPin, LocalFrontier, ReadContext, ReadFormat,
    ReadRequirement, ReadSemantics, ReadToken,
};
use serde::{Deserialize, Serialize};

use super::cuts::bucket_parts;
use super::env::{EntityCell, TEST_HANDLE_KEY};
pub use super::operating_group_statutory::{
    FxRefusalCode, StatutoryApprovalRegistry, compute_elimination_journal_pin, validate_fx_table,
};
use super::operating_group_statutory::{translate_currency_totals, validate_statutory_approval};
pub use super::operating_group_transfers::TransferRefusalCode;
use super::operating_group_transfers::sum_verified_eliminations;
use super::prng::{decimal_from_scaled, decimal_to_scaled};

/// Canonical declared revenue question bound by the `OperatingGroup` ladder.
pub const OPERATING_GROUP_REVENUE_QUESTION: &str = "supply.retail.store_revenue_weekly";

/// Explicit 4-tier `OperatingGroup` reporting ladder (`sampled` test-harness
/// model over real `READ-LOCAL-1` cell cuts; production seams pending S4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatingGroupTier {
    /// Tier 1: Read-only side-by-side per-entity figures in native currencies.
    SideBySide,
    /// Tier 2: Translated into one reporting currency via a pinned as-of FX table.
    FxTranslated,
    /// Tier 3: Translated + bilateral matched inter-entity flows eliminated.
    InterEntityNetted,
    /// Tier 4: Audited statutory consolidated financial statements with close sign-off.
    StatutoryConsolidated,
}

/// Pinned FX rate converting `1 unit` of `from_currency` into `to_currency` at `as_of`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxRateEntry {
    pub from_currency: String,
    pub to_currency: String,
    /// 6-decimal scaled exact rate (e.g. `48_500_000` = `48.500000` EGP per USD).
    pub rate_scaled: i128,
    pub as_of: String,
    pub rate_table_pin: String,
}

/// Cryptographically verifiable evidence for one leg of a bilateral
/// inter-entity transfer: the owning cell's `main` [`ExportRecord`] plus the
/// committed transfer object type and identifier (`supply.PosSale` on seller,
/// `supply.StockLot` on buyer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransferLegEvidence {
    pub export_record: ExportRecord,
    pub object_type: String,
    pub object_id: String,
}

/// One bilateral inter-entity flow matched by cryptographically verified `main`
/// commit [`ExportRecord`]s from both legal-entity cells. Transfer amounts are
/// extracted directly from the verified committed object payloads (never
/// accepted as unverified caller scalars).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterEntityTransfer {
    pub transfer_id: String,
    pub seller_entity_id: String,
    pub buyer_entity_id: String,
    pub currency: String,
    /// Optional pinned spot FX rate converting `seller_currency -> buyer_currency`
    /// when the two legal entities keep books in different currencies. When
    /// `None`, the reporting `fx_rates` table is consulted.
    pub settlement_fx_rate: Option<FxRateEntry>,
    pub seller_leg: Option<TransferLegEvidence>,
    pub buyer_leg: Option<TransferLegEvidence>,
}

/// Statutory close sign-off required exclusively for Tier 4 (`statutory_consolidated`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StatutoryCloseApproval {
    pub period_week: String,
    pub auditor_principal: String,
    pub elimination_journal_pin: String,
    pub approved_at: String,
}

/// One entity's authenticated reporting slice carrying its disclosed
/// [`QueryResult`] and pinned [`CellCutSnapshot`] metadata (`cell_id`,
/// `question_name`, `window_weeks`, `query_pin`, `definition_pin`, and
/// `read_token`). Every slice is re-verified directly against the owning
/// [`EntityCell`] at `cut_revision` before any tier projection succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityReportingSlice {
    pub entity_id: String,
    pub cell_id: CellId,
    pub currency: String,
    pub question_name: String,
    pub window_weeks: Option<u32>,
    pub query_pin: String,
    pub definition_pin: String,
    pub read_token: ReadToken,
    pub revenue_answer: QueryResult,
}

/// Result of projecting an `OperatingGroup` at a requested tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatingGroupProjection {
    pub tier: OperatingGroupTier,
    pub is_consolidated_financial_statement: bool,
    pub read_only: bool,
    pub reporting_currency: Option<String>,
    pub per_currency_revenue: BTreeMap<String, Decimal>,
    pub translated_revenue: Option<Decimal>,
    pub eliminated_inter_entity_revenue: Option<Decimal>,
    pub net_group_revenue: Option<Decimal>,
}

/// Structured refusal reason codes for duplicate entity/cell slice submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateSliceCode {
    DuplicateEntityId,
    DuplicateCellId,
}

/// Structured refusal reason codes for cell cut pin and historical slice verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceRefusalCode {
    EmptySliceSet,
    MissingPins,
    InvalidReadTokenEnvelope,
    ResultPinsDisagree,
    OwningCellAbsent,
    WrongQuestionName,
    CellIdentityOrCurrencyMismatch,
    CutRevisionAbsent,
    UntrustedHistoricalContext,
    ReadTokenValidationFailed,
    PlanPinMismatch,
    LedgerEvaluationFailed,
    MetadataMismatch,
    RevisionHandleMismatch,
    RowsOrLineageMismatch,
    LineageHandleMismatch,
    SuppressedRow,
    EmptyRevenueRows,
    RevenueBucketCurrencyMismatch,
    MissingNumericValue,
}

/// Structured refusal reason codes for Tier 4 statutory close approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatutoryRefusalCode {
    ApprovalAbsent,
    ApprovalFieldsEmpty,
    ApprovalNotIssued,
    JournalPinComputationFailed,
    JournalPinMismatch,
}

/// Deterministic refusal codes for the 4-tier `OperatingGroup` ladder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatingGroupRefusal {
    DuplicateEntitySlice {
        entity_id: String,
        cell_id: String,
        code: DuplicateSliceCode,
    },
    InvalidCellCutPin {
        entity_id: String,
        code: SliceRefusalCode,
        reason: String,
    },
    MissingFxTable {
        from_currency: String,
        to_currency: String,
    },
    InvalidFxTable {
        from_currency: String,
        to_currency: String,
        code: FxRefusalCode,
        reason: String,
    },
    UnmatchedInterEntityTransfer {
        transfer_id: String,
        code: TransferRefusalCode,
        reason: String,
    },
    MissingStatutoryApproval {
        code: StatutoryRefusalCode,
        detail: String,
    },
    ArithmeticOverflow {
        detail: String,
    },
}

/// Extract an authenticated [`EntityReportingSlice`] directly from a real
/// complete [`CellCutSnapshot`] and its disclosed revenue [`QueryResult`]
/// using the pack's default question window.
///
/// # Errors
/// Returns an error if the snapshot is incomplete, lacks the requested
/// question, or carries inconsistent pins.
pub fn slice_from_cut_snapshot(
    entity_id: &str,
    currency: &str,
    snap: &CellCutSnapshot,
    question_name: &str,
) -> Result<EntityReportingSlice, String> {
    slice_from_cut_snapshot_for_weeks(entity_id, currency, snap, question_name, None)
}

/// Extract an authenticated [`EntityReportingSlice`] directly from a real
/// complete [`CellCutSnapshot`] with an optional widened ISO-week horizon.
///
/// # Errors
/// Returns an error if the snapshot is incomplete, lacks the requested
/// question, or carries inconsistent pins.
pub fn slice_from_cut_snapshot_for_weeks(
    entity_id: &str,
    currency: &str,
    snap: &CellCutSnapshot,
    question_name: &str,
    window_weeks: Option<u32>,
) -> Result<EntityReportingSlice, String> {
    if !snap.complete {
        return Err(format!(
            "{entity_id}: cut snapshot incomplete (missing={:?} gates={:?} findings={})",
            snap.missing_feeds, snap.failed_coverage_gates, snap.open_findings
        ));
    }
    let answers = snap
        .answers
        .as_ref()
        .ok_or_else(|| format!("{entity_id}: cut snapshot withheld answers"))?;
    let answer = answers
        .get(question_name)
        .ok_or_else(|| format!("{entity_id}: missing question {question_name} in cut snapshot"))?;
    if !answer.complete || answer.context.scope != snap.scope || answer.context.world != snap.world
    {
        return Err(format!(
            "{entity_id}: disclosed answer {question_name} disagrees with cut snapshot scope/world"
        ));
    }
    Ok(EntityReportingSlice {
        entity_id: entity_id.to_owned(),
        cell_id: snap.cell_id.clone(),
        currency: currency.to_owned(),
        question_name: question_name.to_owned(),
        window_weeks,
        query_pin: answer.query_pin.clone(),
        definition_pin: snap.definition_pin.clone(),
        read_token: snap.read_token.clone(),
        revenue_answer: answer.clone(),
    })
}

impl EntityCell {
    /// Issue an authenticated [`EntityReportingSlice`] from a real cut snapshot
    /// for this cell, verifying that its exact `(cut_revision, context_digest)`
    /// and `AuthorityPin` were ALREADY recorded in `cut_history` by a trusted
    /// cut evaluator. Never enrolls caller-supplied context into `cut_history`.
    ///
    /// # Errors
    /// Returns an error if the snapshot belongs to another cell, is incomplete,
    /// or its `(cut_revision, context_digest)` / `AuthorityPin` is not present
    /// in trusted `cut_history`.
    pub fn issue_reporting_slice(
        &self,
        snap: &CellCutSnapshot,
        question_name: &str,
        window_weeks: Option<u32>,
    ) -> Result<EntityReportingSlice, String> {
        if snap.cell_id != self.cell_id {
            return Err(format!("{}: snapshot cell_id mismatch", self.entity_id));
        }
        let slice = slice_from_cut_snapshot_for_weeks(
            &self.entity_id,
            &self.currency,
            snap,
            question_name,
            window_weeks,
        )?;
        let cut_revision = slice.read_token.context.frontier.revision;
        let Some((trusted_ctx, trusted_pin)) =
            self.recorded_cut_context_at(cut_revision, &slice.revenue_answer.context)
        else {
            return Err(format!(
                "{}: untrusted cut context not recorded in cut_history at revision {cut_revision}",
                self.entity_id
            ));
        };
        if trusted_ctx != slice.revenue_answer.context
            || snap.read_token.context.authority_pin != trusted_pin
        {
            return Err(format!(
                "{}: snapshot context or authority_pin disagrees with recorded cut_history",
                self.entity_id
            ));
        }
        Ok(slice)
    }
}

/// Canonical idempotency key binding a committed leg to `transfer_id`.
#[must_use]
pub fn transfer_leg_key(transfer_id: &str, role: &str) -> String {
    format!("ie-transfer:{transfer_id}:{role}")
}

/// Canonical seller `supply.PosSale` object ID bound to `transfer_id`.
#[must_use]
pub fn transfer_sale_id(transfer_id: &str) -> String {
    format!("SALE-XFER-{transfer_id}")
}

/// Canonical buyer `supply.StockLot` object ID bound to `transfer_id`.
#[must_use]
pub fn transfer_lot_id(transfer_id: &str) -> String {
    format!("LOT-XFER-{transfer_id}")
}

/// Project `slices` at `requested_tier` under fail-closed evidence rules bound
/// directly to `owning_cells`.
///
/// Refuses missing/inconsistent cell cut pins, mutated `QueryResult` rows,
/// `query_pin`/`read_token` mismatches, missing FX tables, unverified or
/// foreign-cell or ledger-absent bilateral transfer exports, missing shared
/// committed transfer identity, replayed/reused transfer legs, mismatched
/// seller vs buyer leg amounts, and unauthenticated statutory close approvals.
///
/// # Errors
/// Returns [`OperatingGroupRefusal`] whenever any tier prerequisite fails closed.
#[allow(
    clippy::too_many_arguments,
    reason = "explicit fail-closed operating group projection inputs with host-owned approval registry"
)]
pub fn evaluate_operating_group_tier(
    requested_tier: OperatingGroupTier,
    owning_cells: &[&EntityCell],
    slices: &[EntityReportingSlice],
    reporting_currency: Option<&str>,
    fx_rates: &[FxRateEntry],
    inter_entity_transfers: &[InterEntityTransfer],
    statutory_approval: Option<&StatutoryCloseApproval>,
    trusted_registry: Option<&StatutoryApprovalRegistry>,
) -> Result<OperatingGroupProjection, OperatingGroupRefusal> {
    validate_unique_slices(slices)?;
    let cell_map: BTreeMap<&str, &EntityCell> = owning_cells
        .iter()
        .map(|cell| (cell.entity_id.as_str(), *cell))
        .collect();
    validate_slice_cut_pins(slices, &cell_map)?;
    let VerifiedCurrencyRevenue {
        scaled_by_currency: by_ccy_scaled,
        formatted_by_currency: per_currency_revenue,
    } = aggregate_verified_revenue_by_currency(slices)?;
    if requested_tier == OperatingGroupTier::SideBySide {
        return Ok(build_projection(
            OperatingGroupTier::SideBySide,
            None,
            per_currency_revenue,
            None,
            None,
            None,
        ));
    }
    let target_ccy = reporting_currency.ok_or_else(|| OperatingGroupRefusal::MissingFxTable {
        from_currency: "*".to_owned(),
        to_currency: "<unspecified>".to_owned(),
    })?;
    let translated_total = translate_currency_totals(&by_ccy_scaled, target_ccy, fx_rates)?;
    let translated_dec = decimal_from_scaled(translated_total)
        .map_err(|detail| OperatingGroupRefusal::ArithmeticOverflow { detail })?;
    if requested_tier == OperatingGroupTier::FxTranslated {
        return Ok(build_projection(
            OperatingGroupTier::FxTranslated,
            Some(target_ccy.to_owned()),
            per_currency_revenue,
            Some(translated_dec),
            None,
            None,
        ));
    }
    let eliminated_scaled = sum_verified_eliminations(
        &cell_map,
        slices,
        inter_entity_transfers,
        target_ccy,
        fx_rates,
    )?;
    let net_scaled = translated_total
        .checked_sub(eliminated_scaled)
        .ok_or_else(|| OperatingGroupRefusal::ArithmeticOverflow {
            detail: "net group revenue underflow".to_owned(),
        })?;
    let eliminated_dec = decimal_from_scaled(eliminated_scaled)
        .map_err(|detail| OperatingGroupRefusal::ArithmeticOverflow { detail })?;
    let net_dec = decimal_from_scaled(net_scaled)
        .map_err(|detail| OperatingGroupRefusal::ArithmeticOverflow { detail })?;
    if requested_tier == OperatingGroupTier::StatutoryConsolidated {
        validate_statutory_approval(
            statutory_approval,
            trusted_registry,
            target_ccy,
            fx_rates,
            slices,
            inter_entity_transfers,
        )?;
    }
    Ok(build_projection(
        requested_tier,
        Some(target_ccy.to_owned()),
        per_currency_revenue,
        Some(translated_dec),
        Some(eliminated_dec),
        Some(net_dec),
    ))
}

fn build_projection(
    tier: OperatingGroupTier,
    reporting_currency: Option<String>,
    per_currency_revenue: BTreeMap<String, Decimal>,
    translated_revenue: Option<Decimal>,
    eliminated_inter_entity_revenue: Option<Decimal>,
    net_group_revenue: Option<Decimal>,
) -> OperatingGroupProjection {
    OperatingGroupProjection {
        tier,
        is_consolidated_financial_statement: tier == OperatingGroupTier::StatutoryConsolidated,
        read_only: true,
        reporting_currency,
        per_currency_revenue,
        translated_revenue,
        eliminated_inter_entity_revenue,
        net_group_revenue,
    }
}

pub(super) fn validate_unique_slices(
    slices: &[EntityReportingSlice],
) -> Result<(), OperatingGroupRefusal> {
    if slices.is_empty() {
        return Err(OperatingGroupRefusal::InvalidCellCutPin {
            entity_id: "<none>".to_owned(),
            code: SliceRefusalCode::EmptySliceSet,
            reason: "at least one entity slice is required".to_owned(),
        });
    }
    let mut seen_entities: BTreeSet<&str> = BTreeSet::new();
    let mut seen_cells: BTreeSet<&str> = BTreeSet::new();
    for slice in slices {
        if !seen_entities.insert(slice.entity_id.as_str()) {
            return Err(OperatingGroupRefusal::DuplicateEntitySlice {
                entity_id: slice.entity_id.clone(),
                cell_id: slice.cell_id.as_str().to_owned(),
                code: DuplicateSliceCode::DuplicateEntityId,
            });
        }
        if !seen_cells.insert(slice.cell_id.as_str()) {
            return Err(OperatingGroupRefusal::DuplicateEntitySlice {
                entity_id: slice.entity_id.clone(),
                cell_id: slice.cell_id.as_str().to_owned(),
                code: DuplicateSliceCode::DuplicateCellId,
            });
        }
    }
    Ok(())
}

fn validate_slice_cut_pins(
    slices: &[EntityReportingSlice],
    cell_map: &BTreeMap<&str, &EntityCell>,
) -> Result<(), OperatingGroupRefusal> {
    for slice in slices {
        let invalid =
            |code: SliceRefusalCode, reason: &str| OperatingGroupRefusal::InvalidCellCutPin {
                entity_id: slice.entity_id.clone(),
                code,
                reason: reason.to_owned(),
            };
        if slice.query_pin.trim().is_empty() || slice.definition_pin.trim().is_empty() {
            return Err(invalid(
                SliceRefusalCode::MissingPins,
                "missing query_pin or definition_pin",
            ));
        }
        let ctx = &slice.read_token.context;
        if slice.read_token.format != ReadFormat::V1
            || ctx.frontier.cell != slice.cell_id
            || ctx.authority_pin.resource_id != slice.entity_id
            || slice.read_token.completeness != Completeness::Complete
            || slice.read_token.semantics != ReadSemantics::Exact
        {
            return Err(invalid(
                SliceRefusalCode::InvalidReadTokenEnvelope,
                "read_token envelope invalid for slice",
            ));
        }
        let expected_def = ctx
            .definition_pin
            .admission_receipt
            .as_deref()
            .unwrap_or(ctx.definition_pin.model_hash.as_str());
        let answer = &slice.revenue_answer;
        if slice.definition_pin != expected_def
            || answer.query_pin != slice.query_pin
            || answer.definition_pin != slice.definition_pin
            || !answer.complete
            || answer.known_as_of != ctx.frontier.revision
            || answer.revision.commits != ctx.frontier.revision
            || answer.context.world != ctx.frontier.world
        {
            return Err(invalid(
                SliceRefusalCode::ResultPinsDisagree,
                "revenue QueryResult pins disagree with slice query_pin/read_token",
            ));
        }
        let Some(owning_cell) = cell_map.get(slice.entity_id.as_str()).copied() else {
            return Err(invalid(
                SliceRefusalCode::OwningCellAbsent,
                "owning cell absent from verification set",
            ));
        };
        verify_slice_against_owning_cell(slice, owning_cell)?;
    }
    Ok(())
}

fn slice_err(
    entity_id: &str,
    code: SliceRefusalCode,
    reason: impl Into<String>,
) -> OperatingGroupRefusal {
    OperatingGroupRefusal::InvalidCellCutPin {
        entity_id: entity_id.to_owned(),
        code,
        reason: reason.into(),
    }
}

fn verify_slice_against_owning_cell(
    slice: &EntityReportingSlice,
    owning_cell: &EntityCell,
) -> Result<(), OperatingGroupRefusal> {
    let eid = slice.entity_id.as_str();
    if slice.question_name != OPERATING_GROUP_REVENUE_QUESTION {
        return Err(slice_err(
            eid,
            SliceRefusalCode::WrongQuestionName,
            format!(
                "operating group requires `{OPERATING_GROUP_REVENUE_QUESTION}`, got `{}`",
                slice.question_name
            ),
        ));
    }
    if owning_cell.cell_id != slice.cell_id || owning_cell.currency != slice.currency {
        return Err(slice_err(
            eid,
            SliceRefusalCode::CellIdentityOrCurrencyMismatch,
            "slice cell_id/currency disagrees with owning cell",
        ));
    }
    let cut_revision = slice.read_token.context.frontier.revision;
    let head = owning_cell
        .head()
        .map_err(|e| slice_err(eid, SliceRefusalCode::LedgerEvaluationFailed, e))?;
    let store = owning_cell
        .cell()
        .map_err(|e| slice_err(eid, SliceRefusalCode::LedgerEvaluationFailed, e))?
        .store();
    let cut_export = (cut_revision <= head.commits)
        .then(|| store.export_record(cut_revision))
        .transpose()
        .map_err(|e| {
            slice_err(
                eid,
                SliceRefusalCode::CutRevisionAbsent,
                format!("read cut export_record({cut_revision}): {e}"),
            )
        })?
        .flatten()
        .ok_or_else(|| {
            slice_err(
                eid,
                SliceRefusalCode::CutRevisionAbsent,
                format!("cut_revision {cut_revision} not present in owning cell ledger"),
            )
        })?;
    let (eval_ctx, trusted_authority_pin) =
        resolve_trusted_cut_context(owning_cell, cut_revision, &slice.revenue_answer.context)
            .map_err(|e| slice_err(eid, SliceRefusalCode::UntrustedHistoricalContext, e))?;
    let (expected_def_pin, expected_model_hash) = verify_slice_read_token(
        slice,
        owning_cell,
        cut_revision,
        cut_export.receipt.body.definitions_version,
        &eval_ctx,
        trusted_authority_pin,
    )?;
    verify_slice_plan_and_cutoff(
        slice,
        owning_cell,
        cut_revision,
        &eval_ctx,
        &expected_def_pin,
        &expected_model_hash,
    )
}

fn verify_slice_plan_and_cutoff(
    slice: &EntityReportingSlice,
    owning_cell: &EntityCell,
    cut_revision: u64,
    eval_ctx: &QueryContext,
    expected_def_pin: &str,
    expected_model_hash: &str,
) -> Result<(), OperatingGroupRefusal> {
    let eid = slice.entity_id.as_str();
    let plan = match slice.window_weeks {
        Some(weeks) => owning_cell.pack.retail_question_for_weeks(
            OPERATING_GROUP_REVENUE_QUESTION,
            weeks,
            5_000,
        ),
        None => owning_cell
            .pack
            .retail_question(OPERATING_GROUP_REVENUE_QUESTION),
    }
    .map_err(|e| slice_err(eid, SliceRefusalCode::PlanPinMismatch, e))?;
    let expected_live_query_pin = norn1_hash_value(&(
        expected_def_pin,
        expected_model_hash,
        plan.question(),
        plan.definitions(),
        plan.max_items(),
        "norn.query/1",
    ))
    .map_err(|e| slice_err(eid, SliceRefusalCode::PlanPinMismatch, e))?;
    if expected_live_query_pin != slice.query_pin || expected_def_pin != slice.definition_pin {
        return Err(slice_err(
            eid,
            SliceRefusalCode::PlanPinMismatch,
            "slice query_pin or definition_pin disagrees with owning cell revenue question plan",
        ));
    }
    let cutoff = KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(eval_ctx.now_ms),
        frontier: cut_revision,
    };
    let store = owning_cell
        .cell()
        .map_err(|e| slice_err(eid, SliceRefusalCode::LedgerEvaluationFailed, e))?
        .store();
    let verified = store
        .evaluate_question_known_at(&plan, eval_ctx.clone(), cutoff, |_| Ok(true))
        .map_err(|e| {
            slice_err(
                eid,
                SliceRefusalCode::LedgerEvaluationFailed,
                format!("re-evaluate pinned cut at {cut_revision}: {e}"),
            )
        })?;
    let expected_slice_pin = norn1_hash_value(&(
        &expected_live_query_pin,
        cutoff.recorded_at.as_millis(),
        cutoff.frontier,
        "norn.query.asof/1",
    ))
    .map_err(|e| slice_err(eid, SliceRefusalCode::PlanPinMismatch, e))?;
    if verified.result.query_pin != expected_slice_pin {
        return Err(slice_err(
            eid,
            SliceRefusalCode::PlanPinMismatch,
            "derived historical slice query_pin disagrees with owning cell evaluator",
        ));
    }
    verify_disclosed_revenue_answer(slice, &verified.result, &expected_live_query_pin, eval_ctx)
}

fn resolve_trusted_cut_context(
    owning_cell: &EntityCell,
    cut_revision: u64,
    answer_ctx: &QueryContext,
) -> Result<(QueryContext, AuthorityPin), String> {
    owning_cell
        .trusted_cut_context_at(cut_revision, answer_ctx)
        .ok_or_else(|| {
            format!("no trusted host QueryContext recorded at cut_revision {cut_revision}")
        })
}

fn verify_slice_read_token(
    slice: &EntityReportingSlice,
    owning_cell: &EntityCell,
    cut_revision: u64,
    definitions_version: u64,
    eval_ctx: &QueryContext,
    trusted_authority_pin: AuthorityPin,
) -> Result<(String, String), OperatingGroupRefusal> {
    let invalid =
        |code: SliceRefusalCode, reason: String| OperatingGroupRefusal::InvalidCellCutPin {
            entity_id: slice.entity_id.clone(),
            code,
            reason,
        };
    let store = owning_cell
        .cell()
        .map_err(|e| invalid(SliceRefusalCode::LedgerEvaluationFailed, e))?
        .store();
    let admission_receipt = if definitions_version == 0 {
        None
    } else {
        store
            .read()
            .installed_definitions(Some(definitions_version))
            .map_err(|e| {
                invalid(
                    SliceRefusalCode::LedgerEvaluationFailed,
                    format!("installed_definitions({definitions_version}): {e}"),
                )
            })?
            .map(|installed| installed.receipt_sha256)
    };
    let model_hash = store.model().model_hash().to_owned();
    let expected_def_pin = admission_receipt
        .clone()
        .unwrap_or_else(|| model_hash.clone());
    let expected_read_ctx = ReadContext {
        frontier: LocalFrontier {
            cell: owning_cell.cell_id.clone(),
            world: eval_ctx.world.clone(),
            revision: cut_revision,
        },
        definition_pin: DefinitionPin {
            version: definitions_version,
            model_hash: model_hash.clone(),
            admission_receipt,
        },
        authority_pin: trusted_authority_pin,
    };
    if slice.read_token.format != ReadFormat::V1
        || slice
            .read_token
            .validate(&expected_read_ctx, ReadRequirement::Exact)
            .is_err()
    {
        return Err(invalid(
            SliceRefusalCode::ReadTokenValidationFailed,
            "slice ReadToken failed exact validation against owning cell cut context".to_owned(),
        ));
    }
    Ok((expected_def_pin, model_hash))
}

#[derive(Serialize)]
struct DisclosedFindingEvidence<'a> {
    #[serde(flatten)]
    context: &'a QueryContext,
    exclusions: &'a BTreeMap<String, String>,
}

pub(super) fn norn1_hash_value<T: Serialize + ?Sized>(value: &T) -> Result<String, String> {
    let bytes = canonical_json_of(value).map_err(|e| format!("canonicalize json: {e:?}"))?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&bytes))
}

fn verify_disclosed_revenue_answer(
    slice: &EntityReportingSlice,
    auth_result: &QueryResult,
    expected_live_query_pin: &str,
    eval_ctx: &QueryContext,
) -> Result<(), OperatingGroupRefusal> {
    let invalid = |code: SliceRefusalCode, reason: &str| OperatingGroupRefusal::InvalidCellCutPin {
        entity_id: slice.entity_id.clone(),
        code,
        reason: reason.to_owned(),
    };
    let disclosed = &slice.revenue_answer;
    let mut expected_revision = auth_result.revision.clone();
    let is_genesis = expected_revision.seq == 0 && expected_revision.hash == GENESIS_HASH;
    if !is_genesis {
        expected_revision.hash = keyed_revision_handle(&TEST_HANDLE_KEY, &expected_revision.hash);
    }
    if disclosed.revision != expected_revision {
        return Err(invalid(
            SliceRefusalCode::RevisionHandleMismatch,
            "slice disclosed revision handle disagrees with owning cell ledger cut",
        ));
    }
    let expected_exclusions: BTreeMap<String, String> = auth_result
        .exclusions
        .iter()
        .map(|(id, finding)| (id.clone(), keyed_finding_handle(&TEST_HANDLE_KEY, finding)))
        .collect();
    if auth_result.grain != disclosed.grain
        || auth_result.effective_as_of != disclosed.effective_as_of
        || auth_result.definition_pin != slice.definition_pin
        || auth_result.complete != disclosed.complete
        || auth_result.freshness != disclosed.freshness
        || auth_result.unlinked != disclosed.unlinked
        || auth_result.source_disagreements != disclosed.source_disagreements
        || disclosed.exclusions != expected_exclusions
    {
        return Err(invalid(
            SliceRefusalCode::MetadataMismatch,
            "slice QueryResult metadata disagrees with owning cell ledger cut",
        ));
    }
    if auth_result.rows != disclosed.rows {
        return Err(invalid(
            SliceRefusalCode::RowsOrLineageMismatch,
            "slice disclosed rows or row lineage disagree with owning cell ledger cut",
        ));
    }
    if disclosed.rows.values().any(|row| row.suppressed) {
        return Err(invalid(
            SliceRefusalCode::SuppressedRow,
            "slice disclosed row is suppressed under DATA-VALUES-1",
        ));
    }
    let raw_lineage_ref = norn1_hash_value(&(
        expected_live_query_pin,
        &auth_result.revision,
        DisclosedFindingEvidence {
            context: eval_ctx,
            exclusions: &auth_result.exclusions,
        },
        &auth_result.rows,
    ))
    .map_err(|e| OperatingGroupRefusal::InvalidCellCutPin {
        entity_id: slice.entity_id.clone(),
        code: SliceRefusalCode::LineageHandleMismatch,
        reason: e,
    })?;
    if !lineage_handle_matches(&TEST_HANDLE_KEY, &raw_lineage_ref, &disclosed.lineage_ref) {
        return Err(invalid(
            SliceRefusalCode::LineageHandleMismatch,
            "slice disclosed lineage_ref handle disagrees with owning cell ledger cut",
        ));
    }
    Ok(())
}

fn derive_slice_revenue_scaled(
    slice: &EntityReportingSlice,
) -> Result<i128, OperatingGroupRefusal> {
    let invalid =
        |code: SliceRefusalCode, reason: String| OperatingGroupRefusal::InvalidCellCutPin {
            entity_id: slice.entity_id.clone(),
            code,
            reason,
        };
    if slice.revenue_answer.rows.is_empty() {
        return Err(invalid(
            SliceRefusalCode::EmptyRevenueRows,
            "disclosed revenue QueryResult has zero rows".to_owned(),
        ));
    }
    let mut total_scaled: i128 = 0;
    for row in slice.revenue_answer.rows.values() {
        if row.suppressed {
            return Err(invalid(
                SliceRefusalCode::SuppressedRow,
                "disclosed revenue bucket is suppressed under DATA-VALUES-1".to_owned(),
            ));
        }
        let parts = bucket_parts(&row.bucket);
        let row_ccy = parts.first().map(String::as_str).ok_or_else(|| {
            invalid(
                SliceRefusalCode::RevenueBucketCurrencyMismatch,
                "revenue bucket missing currency partition".to_owned(),
            )
        })?;
        if row_ccy != slice.currency {
            return Err(invalid(
                SliceRefusalCode::RevenueBucketCurrencyMismatch,
                format!(
                    "revenue bucket currency `{row_ccy}` disagrees with entity book currency `{}`",
                    slice.currency
                ),
            ));
        }
        let value = row.value.ok_or_else(|| {
            invalid(
                SliceRefusalCode::MissingNumericValue,
                "revenue bucket missing exact numeric value".to_owned(),
            )
        })?;
        let scaled_val = decimal_to_scaled(value)
            .map_err(|e| invalid(SliceRefusalCode::MissingNumericValue, e))?;
        total_scaled = total_scaled.checked_add(scaled_val).ok_or_else(|| {
            OperatingGroupRefusal::ArithmeticOverflow {
                detail: format!("revenue sum overflow for {}", slice.entity_id),
            }
        })?;
    }
    Ok(total_scaled)
}

struct VerifiedCurrencyRevenue {
    scaled_by_currency: BTreeMap<String, i128>,
    formatted_by_currency: BTreeMap<String, Decimal>,
}

fn aggregate_verified_revenue_by_currency(
    slices: &[EntityReportingSlice],
) -> Result<VerifiedCurrencyRevenue, OperatingGroupRefusal> {
    let mut by_ccy: BTreeMap<String, i128> = BTreeMap::new();
    for slice in slices {
        let derived_rev = derive_slice_revenue_scaled(slice)?;
        let entry = by_ccy.entry(slice.currency.clone()).or_insert(0);
        *entry = entry.checked_add(derived_rev).ok_or_else(|| {
            OperatingGroupRefusal::ArithmeticOverflow {
                detail: format!("revenue sum overflow for {}", slice.currency),
            }
        })?;
    }
    let mut formatted = BTreeMap::new();
    for (ccy, val) in &by_ccy {
        let dec = decimal_from_scaled(*val)
            .map_err(|detail| OperatingGroupRefusal::ArithmeticOverflow { detail })?;
        formatted.insert(ccy.clone(), dec);
    }
    Ok(VerifiedCurrencyRevenue {
        scaled_by_currency: by_ccy,
        formatted_by_currency: formatted,
    })
}
