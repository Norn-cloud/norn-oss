//! UI Composition Ratio Telemetry (`tier1CatalogRatio`,
//! `traitGenericScreenRatio`, `boundTraitCoverage`, `waivedEscapeHatches`).

use norn_checker::Diagnostic;
use norn_ir::{ArtifactEnvelope, ArtifactPayload, WidgetUx};
use serde_json::{Value, json};

use super::CheckCtx;
use super::pool::OntologyPool;
use super::tier::compute_tier_stats;

/// Format tag of [`UiCompositionTelemetry::to_json_value`].
pub const UI_COMPOSITION_FORMAT: &str = "norn-ui-checker/composition@1";

/// Deterministic UI composition ratio and ontology trait-coverage telemetry.
#[derive(Debug, Clone, PartialEq)]
pub struct UiCompositionTelemetry {
    /// Ratio of Tier-1 (`catalog_t1`) screens/widgets to total screens/widgets (`1.0` when empty).
    pub tier1_catalog_ratio: f64,
    /// Ratio of trait-generic Tier-1 screens to total screens (`1.0` when empty).
    pub trait_generic_screen_ratio: f64,
    /// Ratio of bound ontology traits to total required ontology traits (`1.0` when none required).
    pub bound_trait_coverage: f64,
    /// Count of validly waived, non-duplicating Tier-2 escape hatches.
    pub waived_escape_hatches: usize,
    /// Total evaluated screens across candidate widgets.
    pub total_screens: usize,
    /// Total required ontology traits discovered across candidate widgets.
    pub required_traits: usize,
    /// Total required ontology traits covered by `UiSemanticAnchor` declarations.
    pub bound_traits: usize,
}

impl UiCompositionTelemetry {
    /// Canonical `camelCase` JSON projection of the composition telemetry.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "format": UI_COMPOSITION_FORMAT,
            "tier1CatalogRatio": self.tier1_catalog_ratio,
            "traitGenericScreenRatio": self.trait_generic_screen_ratio,
            "boundTraitCoverage": self.bound_trait_coverage,
            "waivedEscapeHatches": self.waived_escape_hatches,
            "totalScreens": self.total_screens,
            "requiredTraits": self.required_traits,
            "boundTraits": self.bound_traits,
        })
    }
}

/// Complete Ring-0 + Ring-1 UI check report combining diagnostics and composition telemetry.
#[derive(Debug, Clone, PartialEq)]
pub struct UiCheckReport {
    /// All Ring-0 and Ring-1 diagnostics for the checked artifact set.
    pub diagnostics: Vec<Diagnostic>,
    /// Composition ratio and trait-coverage telemetry across candidate widgets.
    pub telemetry: UiCompositionTelemetry,
}

impl UiCheckReport {
    /// Whether zero error-severity diagnostics were produced.
    #[must_use]
    pub fn admitted(&self) -> bool {
        !self.diagnostics.iter().any(Diagnostic::is_error)
    }

    /// Canonical JSON projection including `admitted`, `diagnostics`, and `uiComposition`.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let diagnostics: Vec<Value> = self.diagnostics.iter().map(Diagnostic::to_json).collect();
        json!({
            "admitted": self.admitted(),
            "diagnostics": diagnostics,
            "uiComposition": self.telemetry.to_json_value(),
        })
    }
}

fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        return 1.0;
    }
    let num = f64::from(u32::try_from(numerator).unwrap_or(u32::MAX));
    let den = f64::from(u32::try_from(denominator).unwrap_or(u32::MAX));
    num / den
}

/// Compute deterministic UI composition ratio telemetry across candidate
/// `artifacts` resolved against `base` (pure, zero-IO, `wasm32`-compatible).
#[must_use]
pub fn analyze_ui_composition(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> UiCompositionTelemetry {
    let combined: Vec<ArtifactEnvelope> = base.iter().chain(artifacts).cloned().collect();
    let ontology = OntologyPool::build(&combined);
    let mut total_screens: usize = 0;
    let mut tier1_screens: usize = 0;
    let mut trait_generic_screens: usize = 0;
    let mut waived_escape_hatches: usize = 0;
    let mut required_traits: usize = 0;
    let mut bound_traits: usize = 0;

    for artifact in artifacts {
        let ArtifactPayload::Widget(payload) = &artifact.payload else {
            continue;
        };
        let Some(raw_ux) = payload.ux.as_value() else {
            continue;
        };
        let Ok(ux) = serde_json::to_value(raw_ux).and_then(serde_json::from_value::<WidgetUx>)
        else {
            continue;
        };
        let tier = compute_tier_stats(&ux, &ontology);
        total_screens = total_screens.saturating_add(tier.total_screens);
        tier1_screens = tier1_screens.saturating_add(tier.tier1_screens);
        trait_generic_screens = trait_generic_screens.saturating_add(tier.trait_generic_screens);
        waived_escape_hatches = waived_escape_hatches.saturating_add(tier.waived_escape_hatches);

        let mut ctx = CheckCtx {
            owner: artifact,
            ux: &ux,
            ontology: &ontology,
            findings: Vec::new(),
        };
        let coverage = ctx.check_reverse_trait_coverage();
        required_traits = required_traits.saturating_add(coverage.required_traits);
        bound_traits = bound_traits.saturating_add(coverage.bound_traits);
    }

    UiCompositionTelemetry {
        tier1_catalog_ratio: ratio(tier1_screens, total_screens),
        trait_generic_screen_ratio: ratio(trait_generic_screens, total_screens),
        bound_trait_coverage: ratio(bound_traits, required_traits),
        waived_escape_hatches,
        total_screens,
        required_traits,
        bound_traits,
    }
}
