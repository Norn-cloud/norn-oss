//! Capability-gated UI-to-backend ontology semantic anchors.
//!
//! Semantic anchors let free-form UI surfaces bind slots to backend L1/L2
//! ontology contracts (measures, intervals, approvals, substructural actions,
//! lifecycles, and provenance) while keeping visual style and layout opaque.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::present_non_null;

const fn is_false(value: &bool) -> bool {
    !*value
}

/// Composition tier and its optional waiver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetCompositionTier {
    /// Optional UI composition tier (`catalog_t1` default, or `escape_hatch_t2`).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "WidgetTier")]
    pub tier: Option<WidgetTier>,
    /// Structured waiver required when `tier` is `escape_hatch_t2`.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "WidgetTier2Waiver")]
    pub tier2_waiver: Option<WidgetTier2Waiver>,
}

/// A screen-level composition override and waiver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetPageComposition {
    /// Optional screen-level composition tier overriding the widget's tier.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "WidgetTier")]
    pub tier: Option<WidgetTier>,
    /// Optional screen-level waiver when this page declares `escape_hatch_t2`.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "WidgetTier2Waiver")]
    pub tier2_waiver: Option<WidgetTier2Waiver>,
}

/// Semantic anchor binding one free-form UI slot to a backend ontology contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum UiSemanticAnchor {
    /// An action trigger surface bound to a backend action and optional object type.
    ActionTrigger {
        /// Stable UI slot identifier.
        slot: String,
        /// Action binding or action artifact identifier triggered by this slot.
        action_id: String,
        /// Optional target backend object type name.
        #[serde(
            default,
            deserialize_with = "present_non_null",
            skip_serializing_if = "Option::is_none"
        )]
        #[schemars(with = "String")]
        object_type: Option<String>,
        /// Whether the trigger binds an idempotency key for substructural safety.
        #[serde(default, skip_serializing_if = "is_false")]
        binds_idempotency_key: bool,
        /// Whether the trigger locks while the backend call is pending.
        #[serde(default, skip_serializing_if = "is_false")]
        locks_on_pending: bool,
        /// Whether the trigger locks once the target instance reaches a terminal state.
        #[serde(default, skip_serializing_if = "is_false")]
        locks_on_terminal: bool,
        /// Whether the trigger resets back to idle after a successful call on the same instance.
        #[serde(default, skip_serializing_if = "is_false")]
        resets_to_idle_after_success: bool,
    },
    /// A numeric measure or money display surface bound to a backend property.
    MeasureDisplay {
        /// Stable UI slot identifier.
        slot: String,
        /// Bound backend object type name.
        object_type: String,
        /// Bound property id on `object_type`.
        property: String,
        /// Whether the surface renders the authoritative unit or ISO 4217 currency.
        #[serde(default, skip_serializing_if = "is_false")]
        binds_unit_or_currency: bool,
    },
    /// A temporal interval view or editor bound to a `core.TimeInterval` object.
    IntervalView {
        /// Stable UI slot identifier.
        slot: String,
        /// Bound backend object type name.
        object_type: String,
        /// Whether the surface binds the interval start endpoint (`starts_at`).
        #[serde(default, skip_serializing_if = "is_false")]
        binds_start: bool,
        /// Whether the surface binds the interval end endpoint (`ends_at`).
        #[serde(default, skip_serializing_if = "is_false")]
        binds_end: bool,
        /// Whether the surface binds an explicit IANA timezone.
        #[serde(default, skip_serializing_if = "is_false")]
        binds_timezone: bool,
        /// Whether the surface validates `starts_at < ends_at`.
        #[serde(default, skip_serializing_if = "is_false")]
        validates_order: bool,
    },
    /// An approval decision surface bound to a `gov.Approval` object.
    ApprovalGate {
        /// Stable UI slot identifier.
        slot: String,
        /// Bound backend object type name.
        object_type: String,
        /// Whether `enabledWhen` enforces separation of duties (`actor != requester`).
        #[serde(default, skip_serializing_if = "is_false")]
        enforces_sod_in_enabled_when: bool,
        /// Whether the surface exposes an approve resolution path.
        #[serde(default, skip_serializing_if = "is_false")]
        exposes_approve: bool,
        /// Whether the surface exposes a refuse or return resolution path.
        #[serde(default, skip_serializing_if = "is_false")]
        exposes_refuse_or_return: bool,
    },
    /// A lifecycle status badge or indicator bound to a backend object lifecycle.
    LifecycleBadge {
        /// Stable UI slot identifier.
        slot: String,
        /// Bound backend object type name.
        object_type: String,
        /// Bound lifecycle property id on `object_type`.
        lifecycle_property: String,
        /// Exhaustive list of backend lifecycle states handled by this badge.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        covered_states: Vec<String>,
    },
    /// A derived/KPI or observed surface wired to provenance drill-down.
    ProvenanceTrigger {
        /// Stable UI slot identifier.
        slot: String,
        /// Bound backend object type name.
        object_type: String,
        /// Whether the surface exposes an inspectable lineage/provenance affordance.
        #[serde(default, skip_serializing_if = "is_false")]
        exposes_lineage_affordance: bool,
    },
}

/// UI composition tier for a widget contract or screen page.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub enum WidgetTier {
    /// Standard Tier-1 catalog / trait-generic UI composition (default when omitted).
    #[serde(rename = "catalog_t1")]
    CatalogT1,
    /// Escape-hatch Tier-2 bespoke UI surface requiring a structured waiver.
    #[serde(rename = "escape_hatch_t2")]
    EscapeHatchT2,
}

/// Structured waiver required whenever a widget or page declares `tier: "escape_hatch_t2"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetTier2Waiver {
    /// Short categorical reason why a Tier-1 catalog or trait-generic template cannot serve this surface.
    pub reason: String,
    /// Substantive architectural justification reviewed at admission.
    pub justification: String,
}

/// The application shell for a set of pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetApp {
    /// Stable app id.
    pub app_id: String,
    /// The page opened when the app has no more specific route.
    pub entry_page_id: String,
    /// Pages this app may route to.
    pub page_refs: Vec<WidgetPageRef>,
    /// Typed path-to-page routes.
    pub routes: Vec<WidgetRoute>,
    /// Navigation items in display order.
    pub navigation_item_ids: Vec<String>,
}

/// A reference to a page in this UX contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetPageRef {
    /// Page id declared in `WidgetUx.pages`.
    pub page_id: String,
}

/// One route to a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetRoute {
    /// Stable route id.
    pub route_id: String,
    /// Route pattern interpreted by the host router.
    pub path: String,
    /// Page selected by this route.
    pub page_id: String,
    /// Route parameters mapped to declared page context parameters.
    pub parameters: Vec<WidgetRouteParameter>,
}

/// A route parameter mapped to one typed page context parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetRouteParameter {
    /// Name captured from the route pattern.
    pub route_parameter: String,
    /// Declared parameter on the destination page.
    pub context_parameter_id: String,
}
