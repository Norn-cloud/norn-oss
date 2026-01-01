//! Pinned FX table validation/conversion, canonical elimination journal pin
//! computation, and trusted host-managed Tier 4 statutory close approval
//! registry for [`super::operating_group`].

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::metric::compute::arithmetic::FACTOR;
use norn_ir::canonical::HashProfile;
use serde_json::json;

use super::env::EntityCell;
use super::operating_group::{
    EntityReportingSlice, FxRateEntry, InterEntityTransfer, OperatingGroupRefusal,
    StatutoryCloseApproval, StatutoryRefusalCode, norn1_hash_value, validate_unique_slices,
};
use super::operating_group_transfers::extract_seller_sale_leg;
use super::prng::{HALF_FACTOR, div_i128};

/// Structured refusal reason codes for pinned FX table validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxRefusalCode {
    EmptyCurrency,
    MissingMetadata,
    NonPositiveRate,
    DuplicatePair,
}

/// Validate a pinned FX rate table fail-closed before approval issuance,
/// journal pin computation, or currency translation.
///
/// Rejects empty currency codes, missing `as_of`/`rate_table_pin` metadata,
/// non-positive rates, and duplicate/ambiguous `(from_currency, to_currency)`
/// pairs.
///
/// # Errors
/// Returns [`OperatingGroupRefusal::InvalidFxTable`] if any entry is malformed
/// or any `(from_currency, to_currency)` pair appears more than once.
pub fn validate_fx_table(fx_table: &[FxRateEntry]) -> Result<(), OperatingGroupRefusal> {
    let mut seen_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    for entry in fx_table {
        let invalid = |code: FxRefusalCode, reason: &str| OperatingGroupRefusal::InvalidFxTable {
            from_currency: entry.from_currency.clone(),
            to_currency: entry.to_currency.clone(),
            code,
            reason: reason.to_owned(),
        };
        if entry.from_currency.trim().is_empty() || entry.to_currency.trim().is_empty() {
            return Err(invalid(
                FxRefusalCode::EmptyCurrency,
                "FX rate entry currency codes must be non-empty",
            ));
        }
        if entry.as_of.trim().is_empty() || entry.rate_table_pin.trim().is_empty() {
            return Err(invalid(
                FxRefusalCode::MissingMetadata,
                "FX rate entry as_of and rate_table_pin must be non-empty",
            ));
        }
        if entry.rate_scaled <= 0 {
            return Err(invalid(
                FxRefusalCode::NonPositiveRate,
                "FX rate_scaled must be strictly positive",
            ));
        }
        if !seen_pairs.insert((entry.from_currency.as_str(), entry.to_currency.as_str())) {
            return Err(invalid(
                FxRefusalCode::DuplicatePair,
                "duplicate/ambiguous FX rate pair in pinned FX table",
            ));
        }
    }
    Ok(())
}

pub(super) fn translate_currency_totals(
    by_ccy: &BTreeMap<String, i128>,
    target_ccy: &str,
    fx_rates: &[FxRateEntry],
) -> Result<i128, OperatingGroupRefusal> {
    validate_fx_table(fx_rates)?;
    let mut total: i128 = 0;
    for (ccy, val) in by_ccy {
        let converted = convert_scaled(*val, ccy, target_ccy, fx_rates)?;
        total = total.checked_add(converted).ok_or_else(|| {
            OperatingGroupRefusal::ArithmeticOverflow {
                detail: "translated revenue sum overflow".to_owned(),
            }
        })?;
    }
    Ok(total)
}

pub(super) fn convert_scaled(
    amount_scaled: i128,
    source_ccy: &str,
    target_ccy: &str,
    fx_rates: &[FxRateEntry],
) -> Result<i128, OperatingGroupRefusal> {
    validate_fx_table(fx_rates)?;
    if source_ccy == target_ccy {
        return Ok(amount_scaled);
    }
    let rate = fx_rates
        .iter()
        .find(|entry| entry.from_currency == source_ccy && entry.to_currency == target_ccy)
        .ok_or_else(|| OperatingGroupRefusal::MissingFxTable {
            from_currency: source_ccy.to_owned(),
            to_currency: target_ccy.to_owned(),
        })?;
    let product = amount_scaled.checked_mul(rate.rate_scaled).ok_or_else(|| {
        OperatingGroupRefusal::ArithmeticOverflow {
            detail: format!("FX multiply overflow for {source_ccy}->{target_ccy}"),
        }
    })?;
    let adjusted = if product >= 0 {
        product.checked_add(HALF_FACTOR)
    } else {
        product.checked_sub(HALF_FACTOR)
    }
    .ok_or_else(|| OperatingGroupRefusal::ArithmeticOverflow {
        detail: "FX rounding overflow".to_owned(),
    })?;
    Ok(div_i128(adjusted, FACTOR))
}

/// Trusted host-managed statutory close approval registry (authority ledger).
///
/// Tier 4 (`statutory_consolidated`) verifies submitted approvals against this
/// host-owned registry in addition to recomputing the canonical elimination
/// journal digest over authenticated cuts, transfers, reporting currency, and
/// validated FX rates.
#[derive(Debug, Default, Clone)]
pub struct StatutoryApprovalRegistry {
    issued: BTreeSet<StatutoryCloseApproval>,
}

impl StatutoryApprovalRegistry {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            issued: BTreeSet::new(),
        }
    }

    /// Issue and record an authenticated Tier 4 [`StatutoryCloseApproval`] bound
    /// to `(period_week, auditor_principal, approved_at)`, `reporting_currency`,
    /// validated `fx_rates`, authenticated `slices`, and bilateral `transfers`.
    ///
    /// # Errors
    /// Returns [`OperatingGroupRefusal`] if metadata is empty, the FX table is
    /// invalid/ambiguous, or pin computation fails.
    pub fn issue_approval(
        &mut self,
        meta: (&str, &str, &str),
        reporting_currency: &str,
        fx_rates: &[FxRateEntry],
        slices: &[EntityReportingSlice],
        transfers: &[InterEntityTransfer],
    ) -> Result<StatutoryCloseApproval, OperatingGroupRefusal> {
        let (period_week, auditor_principal, approved_at) = meta;
        if auditor_principal.trim().is_empty()
            || period_week.trim().is_empty()
            || approved_at.trim().is_empty()
            || reporting_currency.trim().is_empty()
        {
            return Err(OperatingGroupRefusal::MissingStatutoryApproval {
                code: StatutoryRefusalCode::ApprovalFieldsEmpty,
                detail:
                    "auditor_principal, period_week, approved_at, and reporting_currency must be non-empty"
                        .to_owned(),
            });
        }
        validate_fx_table(fx_rates)?;
        let elimination_journal_pin = compute_elimination_journal_pin(
            period_week,
            reporting_currency,
            fx_rates,
            slices,
            transfers,
        )?;
        let approval = StatutoryCloseApproval {
            period_week: period_week.to_owned(),
            auditor_principal: auditor_principal.to_owned(),
            elimination_journal_pin,
            approved_at: approved_at.to_owned(),
        };
        self.issued.insert(approval.clone());
        Ok(approval)
    }

    #[must_use]
    pub(super) fn is_issued(&self, approval: &StatutoryCloseApproval) -> bool {
        self.issued.contains(approval)
    }
}

fn canonical_fx_json(entry: &FxRateEntry) -> serde_json::Value {
    json!({
        "fromCurrency": entry.from_currency,
        "toCurrency": entry.to_currency,
        "rateScaled": entry.rate_scaled.to_string(),
        "asOf": entry.as_of,
        "rateTablePin": entry.rate_table_pin,
    })
}

/// Compute the deterministic `Norn1` canonical elimination journal pin binding
/// `period_week`, `reporting_currency`, validated `fx_rates`, every entity
/// slice's authenticated cut pins (`entityId`, `cellId`, `currency`,
/// `cutRevision`, `queryPin`, `definitionPin`, `revisionSeq`, `revisionHash`,
/// `contextDigest`, `readTokenDigest`, `lineageHandle`), and every bilateral
/// transfer's verified export hashes, committed object IDs, settlement FX rate,
/// and committed amounts.
///
/// # Errors
/// Returns [`OperatingGroupRefusal::DuplicateEntitySlice`],
/// [`OperatingGroupRefusal::InvalidFxTable`], or
/// [`OperatingGroupRefusal::MissingStatutoryApproval`] if slices duplicate an
/// entity/cell, the FX table has duplicate/invalid rates, any transfer lacks
/// bilateral leg evidence, or hashing fails.
pub fn compute_elimination_journal_pin(
    period_week: &str,
    reporting_currency: &str,
    fx_rates: &[FxRateEntry],
    slices: &[EntityReportingSlice],
    transfers: &[InterEntityTransfer],
) -> Result<String, OperatingGroupRefusal> {
    validate_unique_slices(slices)?;
    validate_fx_table(fx_rates)?;
    let slice_pins = collect_slice_journal_pins(slices)?;
    let mut fx_pins: Vec<serde_json::Value> = fx_rates.iter().map(canonical_fx_json).collect();
    fx_pins.sort_by_key(ToString::to_string);
    let transfer_pins = collect_transfer_journal_pins(transfers)?;
    let payload = json!({
        "periodWeek": period_week,
        "reportingCurrency": reporting_currency,
        "fxRates": fx_pins,
        "slices": slice_pins,
        "transfers": transfer_pins,
    })
    .to_string();
    HashProfile::Norn1.hash_json(&payload).map_err(|e| {
        OperatingGroupRefusal::MissingStatutoryApproval {
            code: StatutoryRefusalCode::JournalPinComputationFailed,
            detail: format!("hash elimination journal: {e:?}"),
        }
    })
}

fn collect_slice_journal_pins(
    slices: &[EntityReportingSlice],
) -> Result<Vec<serde_json::Value>, OperatingGroupRefusal> {
    let pin_err = |detail: String| OperatingGroupRefusal::MissingStatutoryApproval {
        code: StatutoryRefusalCode::JournalPinComputationFailed,
        detail,
    };
    let mut slice_pins: Vec<serde_json::Value> = Vec::with_capacity(slices.len());
    for slice in slices {
        let context_digest =
            EntityCell::query_context_digest(&slice.revenue_answer.context).map_err(pin_err)?;
        let read_token_digest = norn1_hash_value(&slice.read_token).map_err(pin_err)?;
        slice_pins.push(json!({
            "entityId": slice.entity_id,
            "cellId": slice.cell_id.as_str(),
            "currency": slice.currency,
            "cutRevision": slice.read_token.context.frontier.revision,
            "queryPin": slice.query_pin,
            "definitionPin": slice.definition_pin,
            "revisionSeq": slice.revenue_answer.revision.seq,
            "revisionHash": slice.revenue_answer.revision.hash,
            "contextDigest": context_digest,
            "readTokenDigest": read_token_digest,
            "lineageHandle": slice.revenue_answer.lineage_ref,
        }));
    }
    slice_pins.sort_by_key(ToString::to_string);
    Ok(slice_pins)
}

fn collect_transfer_journal_pins(
    transfers: &[InterEntityTransfer],
) -> Result<Vec<serde_json::Value>, OperatingGroupRefusal> {
    let mut transfer_pins: Vec<serde_json::Value> = Vec::with_capacity(transfers.len());
    let mut seen_legs: BTreeSet<(String, u64)> = BTreeSet::new();
    for xfer in transfers {
        if let Some(spot_rate) = &xfer.settlement_fx_rate {
            validate_fx_table(std::slice::from_ref(spot_rate))?;
        }
        let (Some(seller_leg), Some(buyer_leg)) = (&xfer.seller_leg, &xfer.buyer_leg) else {
            return Err(OperatingGroupRefusal::MissingStatutoryApproval {
                code: StatutoryRefusalCode::JournalPinComputationFailed,
                detail: format!(
                    "transfer {} missing bilateral leg evidence",
                    xfer.transfer_id
                ),
            });
        };
        let seller_leg_key = (
            seller_leg.object_id.clone(),
            seller_leg.export_record.receipt.body.commit_seq,
        );
        let buyer_leg_key = (
            buyer_leg.object_id.clone(),
            buyer_leg.export_record.receipt.body.commit_seq,
        );
        if !seen_legs.insert(seller_leg_key) || !seen_legs.insert(buyer_leg_key) {
            return Err(OperatingGroupRefusal::MissingStatutoryApproval {
                code: StatutoryRefusalCode::JournalPinComputationFailed,
                detail: format!(
                    "duplicate_transfer_leg in journal pin for {}",
                    xfer.transfer_id
                ),
            });
        }
        let committed_seller =
            extract_seller_sale_leg(&xfer.transfer_id, seller_leg).map_err(|err| {
                OperatingGroupRefusal::MissingStatutoryApproval {
                    code: StatutoryRefusalCode::JournalPinComputationFailed,
                    detail: format!("seller leg invalid for {}: {err:?}", xfer.transfer_id),
                }
            })?;
        transfer_pins.push(json!({
            "transferId": xfer.transfer_id,
            "sellerEntityId": xfer.seller_entity_id,
            "buyerEntityId": xfer.buyer_entity_id,
            "currency": xfer.currency,
            "settlementFxRate": xfer.settlement_fx_rate.as_ref().map(canonical_fx_json),
            "sellerObjectId": seller_leg.object_id,
            "buyerObjectId": buyer_leg.object_id,
            "sellerHash": seller_leg.export_record.receipt.hash,
            "buyerHash": buyer_leg.export_record.receipt.hash,
            "amountScaled": committed_seller.amount_scaled.to_string(),
        }));
    }
    transfer_pins.sort_by_key(ToString::to_string);
    Ok(transfer_pins)
}

pub(super) fn validate_statutory_approval(
    approval: Option<&StatutoryCloseApproval>,
    trusted_registry: Option<&StatutoryApprovalRegistry>,
    reporting_currency: &str,
    fx_rates: &[FxRateEntry],
    slices: &[EntityReportingSlice],
    transfers: &[InterEntityTransfer],
) -> Result<(), OperatingGroupRefusal> {
    let Some(signoff) = approval else {
        return Err(OperatingGroupRefusal::MissingStatutoryApproval {
            code: StatutoryRefusalCode::ApprovalAbsent,
            detail: "statutory_consolidated requires auditor close approval and elimination pin"
                .to_owned(),
        });
    };
    if signoff.auditor_principal.trim().is_empty()
        || signoff.period_week.trim().is_empty()
        || signoff.approved_at.trim().is_empty()
    {
        return Err(OperatingGroupRefusal::MissingStatutoryApproval {
            code: StatutoryRefusalCode::ApprovalFieldsEmpty,
            detail: "auditor_principal, period_week, and approved_at must be non-empty".to_owned(),
        });
    }
    let expected_pin = compute_elimination_journal_pin(
        &signoff.period_week,
        reporting_currency,
        fx_rates,
        slices,
        transfers,
    )?;
    if signoff.elimination_journal_pin != expected_pin {
        return Err(OperatingGroupRefusal::MissingStatutoryApproval {
            code: StatutoryRefusalCode::JournalPinMismatch,
            detail: "elimination_journal_pin does not match authenticated cuts, transfers, reporting currency, and FX rates"
                .to_owned(),
        });
    }
    if !trusted_registry.is_some_and(|registry| registry.is_issued(signoff)) {
        return Err(OperatingGroupRefusal::MissingStatutoryApproval {
            code: StatutoryRefusalCode::ApprovalNotIssued,
            detail: "statutory close approval not present in host trusted approval registry"
                .to_owned(),
        });
    }
    Ok(())
}
