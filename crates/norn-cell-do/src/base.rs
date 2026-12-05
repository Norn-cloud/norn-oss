//! The trusted base this host compiles in.
//!
//! A tenant never submits these. Provisioning prepends them to the tenant's
//! artifacts and admits the tenant's as candidates against them
//! (`norn_api::provision`), so what a cell trusts is decided by this build,
//! never by a name or bytes in a request. A submission names the base it was
//! authored against by digest (`TrustedBase::sha256`).
//!
//! The base is the reserved-namespace (`core.`, `std.`) artifacts the host's
//! seeded demo cell admits with, read from `registry/core/artifacts`: an
//! admissible base this host already serves. Not every reserved registry
//! artifact is one on its own (`core.Order.interface` names value types and
//! interfaces that no reserved artifact defines), so the base is listed, and
//! `tests/provision.rs` checks the list against the seed and the registry.

use norn_api::provision::TrustedBase;

use crate::seed::SeedError;

/// The trusted base: one artifact envelope each.
pub const SOURCES: [&str; 47] = [
    include_str!("../../../registry/packs/rea/artifacts/core.Agent.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.AgentRole.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.BalancedConversion.inputs_and_outputs.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.BalancedConversion.interface.json"),
    include_str!("../../../registry/core/artifacts/core.Change.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Claim.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Commitment.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Conversion.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.DualityExchange.duality_transfers.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.DualityExchange.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.DualityExchange.participation_agents.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.EconomicEvent.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.EconomicEvent.reversal_matches_original.law.json"
    ),
    include_str!("../../../registry/core/artifacts/core.Entitlement.entity.json"),
    include_str!("../../../registry/core/artifacts/core.Evidence.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Exchange.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Hold.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.Hold.measure_matches_resource.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.HoldableResource.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.HoldableResource.open_holds_within_quantity.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.LedgerEffect.interface.json"),
    include_str!("../../../registry/core/artifacts/core.Measure.interface.json"),
    include_str!("../../../registry/core/artifacts/core.Observation.interface.json"),
    include_str!("../../../registry/core/artifacts/core.Occurrence.interface.json"),
    include_str!("../../../registry/core/artifacts/core.Principal.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.Resource.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.ReversibleEvent.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.ReversibleEvent.no_reversal_of_reversal.law.json"
    ),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.ReversibleEvent.reversal_flag_requires_link.law.json"
    ),
    include_str!("../../../registry/core/artifacts/core.TaxonomyTerm.entity.json"),
    include_str!("../../../registry/core/artifacts/core.TimeInterval.interface.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.ValuedEvent.effects_balance.law.json"),
    include_str!("../../../registry/packs/rea/artifacts/core.ValuedEvent.interface.json"),
    include_str!(
        "../../../registry/packs/rea/artifacts/core.ValuedLedgerEffect.currency_matches_event.law.json"
    ),
    include_str!("../../../registry/packs/rea/artifacts/core.ValuedLedgerEffect.interface.json"),
    include_str!("../../../registry/core/artifacts/core.analytics.Restatement.entity.json"),
    include_str!(
        "../../../registry/core/artifacts/core.analytics.RestatementEvidence.interface.json"
    ),
    include_str!("../../../registry/core/artifacts/core.analytics.restatement.access.policy.json"),
    include_str!(
        "../../../registry/core/artifacts/core.analytics.restatement.activate.action.json"
    ),
    include_str!("../../../registry/core/artifacts/core.analytics.restatement.approve.action.json"),
    include_str!("../../../registry/core/artifacts/core.analytics.restatement_policy.law.json"),
    include_str!("../../../registry/core/artifacts/core.profile.json"),
    include_str!("../../../registry/core/artifacts/core.time.json"),
    include_str!("../../../registry/core/artifacts/core.units.json"),
    include_str!("../../../registry/core/artifacts/core.value_types.entity.json"),
    include_str!("../../../registry/core/artifacts/std.value_types.entity.json"),
];

/// The registry packs a hosted three-systems tenant submits over the base
/// (`tests/hosted_load.rs`; `norn init --template three-systems` copies the
/// same set).
pub const TENANT_PACKS: [&str; 6] = [
    "canon",
    "erpnext",
    "locale-ar",
    "odoo",
    "shopify",
    "sources",
];

/// The cell-owned `norn.` core artifacts the base lacks, by registry file
/// stem: the link claims and source evidence the cell writes for every mapped
/// link and source row, and the source-document interface. A tenant submits
/// them only while the base lacks them.
pub const CELL_OWNED: [&str; 3] = [
    "norn.ObservedLinkClaim.entity",
    "norn.SourceDocument.interface",
    "norn.SourceEvidence.interface",
];

/// The host's trusted base.
///
/// # Errors
/// A compiled-in source is not a reserved-namespace artifact envelope.
pub fn trusted_base() -> Result<TrustedBase, SeedError> {
    static BASE: std::sync::OnceLock<Result<TrustedBase, String>> = std::sync::OnceLock::new();
    BASE.get_or_init(|| TrustedBase::from_sources(&SOURCES))
        .clone()
        .map_err(|error| SeedError(format!("trusted base: {error}")))
}
