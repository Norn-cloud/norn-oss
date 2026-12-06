//! Tier-1 / Tier-2 escape-hatch gating (`widget.tier2.unwaived`).
//!
//! Enforces that any widget or page declaring `tier: "escape_hatch_t2"` carries
//! a structured `tier2Waiver` (`reason` + substantive `justification`) AND does
//! not duplicate a standard Tier-1 trait template (approval inbox, CRUD action
//! form, or object explorer).

use std::collections::BTreeMap;

use norn_ir::{
    UiSemanticAnchor, WidgetCatalogEntry, WidgetComponent, WidgetNode, WidgetPage, WidgetTier,
    WidgetTier2Waiver, WidgetTrust, WidgetUx, WidgetViewKind,
};

use super::pool::OntologyPool;
use super::reverse::collect_referenced_objects;
use super::{APPROVAL_ANCESTORS, CheckCtx, codes};

const MIN_JUSTIFICATION_LEN: usize = 12;

/// Screen-tier and escape-hatch counts for one widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TierStats {
    /// Total screens evaluated (each page, or `1` for page-less widgets).
    pub(crate) total_screens: usize,
    /// Screens running on Tier-1 (`catalog_t1`, default when `tier` is omitted).
    pub(crate) tier1_screens: usize,
    /// Tier-1 screens composed strictly from semantic views / trait-generic templates
    /// without opaque custom islands.
    pub(crate) trait_generic_screens: usize,
    /// Validly waived, non-duplicating Tier-2 escape-hatch screens/widgets.
    pub(crate) waived_escape_hatches: usize,
}

impl CheckCtx<'_> {
    /// Check Tier-1 / Tier-2 escape-hatch gating across `self.ux` and all of
    /// its pages, returning counts for composition telemetry.
    pub(super) fn check_tier_gating(&mut self) -> TierStats {
        let catalog_by_id: BTreeMap<&str, &WidgetCatalogEntry> = self
            .ux
            .catalog
            .iter()
            .map(|entry| (entry.entry_id.as_str(), entry))
            .collect();
        let referenced = collect_referenced_objects(self.ux, self.ontology);
        let binds_approval = referenced.keys().any(|name| {
            self.ontology
                .implements_or_extends(name, APPROVAL_ANCESTORS)
        }) || self
            .ux
            .semantic_anchors
            .iter()
            .any(|anchor| matches!(anchor, UiSemanticAnchor::ApprovalGate { .. }));

        let mut stats = TierStats::default();
        let mut findings = Vec::new();
        let widget_tier = self.ux.composition.tier.unwrap_or(WidgetTier::CatalogT1);

        if self.ux.pages.is_empty() {
            stats.total_screens = 1;
            if widget_tier == WidgetTier::EscapeHatchT2 {
                let valid = evaluate_tier2(
                    "widget",
                    "/payload/ux/tier2Waiver",
                    self.ux.composition.tier2_waiver.as_ref(),
                    duplicate_template_on_widget(self.ux, binds_approval),
                    &mut findings,
                );
                if valid {
                    stats.waived_escape_hatches = 1;
                }
            } else {
                stats.tier1_screens = 1;
                if !self
                    .ux
                    .catalog
                    .iter()
                    .any(|entry| entry.trust == WidgetTrust::OpaqueIsland)
                {
                    stats.trait_generic_screens = 1;
                }
            }
        } else {
            for (idx, page) in self.ux.pages.iter().enumerate() {
                stats.total_screens = stats.total_screens.saturating_add(1);
                let page_tier = page.composition.tier.unwrap_or(widget_tier);
                let has_island = node_has_opaque_island(&page.root, &catalog_by_id);
                if page_tier == WidgetTier::EscapeHatchT2 {
                    let waiver = page.composition.tier2_waiver.as_ref().or(self
                        .ux
                        .composition
                        .tier2_waiver
                        .as_ref());
                    let composition = if has_island {
                        PageComposition::OpaqueIsland
                    } else {
                        PageComposition::Composed { binds_approval }
                    };
                    let dup = duplicate_template_on_page(page, self.ux, composition);
                    let valid = evaluate_tier2(
                        &format!("page {:?}", page.page_id),
                        &format!("/payload/ux/pages/{idx}/tier2Waiver"),
                        waiver,
                        dup,
                        &mut findings,
                    );
                    if valid {
                        stats.waived_escape_hatches = stats.waived_escape_hatches.saturating_add(1);
                    }
                } else {
                    stats.tier1_screens = stats.tier1_screens.saturating_add(1);
                    if page.view.is_some() || !has_island {
                        stats.trait_generic_screens = stats.trait_generic_screens.saturating_add(1);
                    }
                }
            }
        }

        for (pointer, message) in findings {
            self.push(codes::TIER2_UNWAIVED, &pointer, message);
        }
        stats
    }
}

/// Pure read-only tier evaluation used by telemetry aggregation.
pub(crate) fn compute_tier_stats(ux: &WidgetUx, ontology: &OntologyPool) -> TierStats {
    let catalog_by_id: BTreeMap<&str, &WidgetCatalogEntry> = ux
        .catalog
        .iter()
        .map(|entry| (entry.entry_id.as_str(), entry))
        .collect();
    let referenced = collect_referenced_objects(ux, ontology);
    let binds_approval = referenced
        .keys()
        .any(|name| ontology.implements_or_extends(name, APPROVAL_ANCESTORS))
        || ux
            .semantic_anchors
            .iter()
            .any(|anchor| matches!(anchor, UiSemanticAnchor::ApprovalGate { .. }));

    let mut stats = TierStats::default();
    let widget_tier = ux.composition.tier.unwrap_or(WidgetTier::CatalogT1);
    if ux.pages.is_empty() {
        stats.total_screens = 1;
        if widget_tier == WidgetTier::EscapeHatchT2 {
            if is_valid_waiver(ux.composition.tier2_waiver.as_ref())
                && duplicate_template_on_widget(ux, binds_approval).is_none()
            {
                stats.waived_escape_hatches = 1;
            }
        } else {
            stats.tier1_screens = 1;
            if !ux
                .catalog
                .iter()
                .any(|entry| entry.trust == WidgetTrust::OpaqueIsland)
            {
                stats.trait_generic_screens = 1;
            }
        }
        return stats;
    }

    for page in &ux.pages {
        stats.total_screens = stats.total_screens.saturating_add(1);
        let page_tier = page.composition.tier.unwrap_or(widget_tier);
        let has_island = node_has_opaque_island(&page.root, &catalog_by_id);
        if page_tier == WidgetTier::EscapeHatchT2 {
            let waiver = page
                .composition
                .tier2_waiver
                .as_ref()
                .or(ux.composition.tier2_waiver.as_ref());
            let composition = if has_island {
                PageComposition::OpaqueIsland
            } else {
                PageComposition::Composed { binds_approval }
            };
            if is_valid_waiver(waiver)
                && duplicate_template_on_page(page, ux, composition).is_none()
            {
                stats.waived_escape_hatches = stats.waived_escape_hatches.saturating_add(1);
            }
        } else {
            stats.tier1_screens = stats.tier1_screens.saturating_add(1);
            if page.view.is_some() || !has_island {
                stats.trait_generic_screens = stats.trait_generic_screens.saturating_add(1);
            }
        }
    }
    stats
}

fn evaluate_tier2(
    surface: &str,
    pointer: &str,
    waiver: Option<&WidgetTier2Waiver>,
    duplicate_template: Option<&'static str>,
    findings: &mut Vec<(String, String)>,
) -> bool {
    let mut ok = true;
    if !is_valid_waiver(waiver) {
        ok = false;
        findings.push((
            pointer.to_owned(),
            format!(
                "{surface} declares `escape_hatch_t2` without a valid `tier2Waiver` (non-empty `reason` and substantive `justification`)"
            ),
        ));
    }
    if let Some(template) = duplicate_template {
        ok = false;
        findings.push((
            pointer.to_owned(),
            format!(
                "{surface} declares `escape_hatch_t2` while duplicating standard Tier-1 trait template `{template}`; compose it as `catalog_t1` instead"
            ),
        ));
    }
    ok
}

fn is_valid_waiver(waiver: Option<&WidgetTier2Waiver>) -> bool {
    waiver.is_some_and(|w| {
        !w.reason.trim().is_empty() && w.justification.trim().len() >= MIN_JUSTIFICATION_LEN
    })
}

fn duplicate_template_on_widget(ux: &WidgetUx, binds_approval: bool) -> Option<&'static str> {
    let has_island = ux
        .catalog
        .iter()
        .any(|entry| entry.trust == WidgetTrust::OpaqueIsland);
    if has_island {
        return None;
    }
    if binds_approval {
        return Some("approval_inbox");
    }
    if !ux.forms.is_empty() {
        return Some("crud_action_form");
    }
    None
}

#[derive(Clone, Copy)]
enum PageComposition {
    OpaqueIsland,
    Composed { binds_approval: bool },
}

fn duplicate_template_on_page(
    page: &WidgetPage,
    ux: &WidgetUx,
    composition: PageComposition,
) -> Option<&'static str> {
    let PageComposition::Composed { binds_approval } = composition else {
        return None;
    };
    if let Some(view) = &page.view {
        match view.kind {
            WidgetViewKind::DecisionInbox => return Some("approval_inbox"),
            WidgetViewKind::Form => return Some("crud_action_form"),
            WidgetViewKind::Collection | WidgetViewKind::Record => return Some("object_explorer"),
            WidgetViewKind::Question
            | WidgetViewKind::Dashboard
            | WidgetViewKind::Run
            | WidgetViewKind::Lineage
            | WidgetViewKind::Lifecycle => {}
        }
    }
    if binds_approval && (node_has_list_or_detail(&page.root) || node_has_action(&page.root)) {
        return Some("approval_inbox");
    }
    if node_has_form(&page.root) && !ux.forms.is_empty() {
        return Some("crud_action_form");
    }
    if node_has_list_or_detail(&page.root) && !ux.data_bindings.is_empty() {
        return Some("object_explorer");
    }
    None
}

fn node_has_opaque_island(
    node: &WidgetNode,
    catalog_by_id: &BTreeMap<&str, &WidgetCatalogEntry>,
) -> bool {
    if let WidgetComponent::Catalog { entry, .. } = &node.component
        && catalog_by_id
            .get(entry.entry_id.as_str())
            .is_some_and(|declared| declared.trust == WidgetTrust::OpaqueIsland)
    {
        return true;
    }
    node.children
        .iter()
        .any(|child| node_has_opaque_island(child, catalog_by_id))
}

fn node_has_form(node: &WidgetNode) -> bool {
    matches!(node.component, WidgetComponent::Form { .. })
        || node.children.iter().any(node_has_form)
}

fn node_has_list_or_detail(node: &WidgetNode) -> bool {
    matches!(
        node.component,
        WidgetComponent::List { .. } | WidgetComponent::Detail { .. }
    ) || node.children.iter().any(node_has_list_or_detail)
}

fn node_has_action(node: &WidgetNode) -> bool {
    matches!(node.component, WidgetComponent::Action { .. })
        || node.children.iter().any(node_has_action)
}
