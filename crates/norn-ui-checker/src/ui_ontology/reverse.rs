//! Reverse trait coverage (`widget.ontology.unbound_trait`) and raw value
//! escape detection (`widget.ontology.raw_value_escape`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::{
    ConsumptionMode, UiSemanticAnchor, WidgetCatalogEntry, WidgetComponent, WidgetNode,
    WidgetOverrideValue, WidgetTrust, WidgetUx, WidgetViewSubject,
};

use super::pool::OntologyPool;
use super::{APPROVAL_ANCESTORS, CheckCtx, PROVENANCE_ANCESTORS, codes};

const RAW_TOKENS: &[&str] = &["rawPayload", "raw_payload", "$raw"];
const COLL_TOKENS: &[&str] = &[
    "selection",
    "records",
    "rows",
    "items",
    "data",
    "list",
    "collection",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TraitCoverage {
    pub(crate) required_traits: usize,
    pub(crate) bound_traits: usize,
}

impl CheckCtx<'_> {
    pub(super) fn check_reverse_trait_coverage(&mut self) -> TraitCoverage {
        let referenced = collect_referenced_objects(self.ux, self.ontology);
        let (mut coverage, mut findings) = (TraitCoverage::default(), Vec::new());
        for (obj, ptr) in &referenced {
            self.check_object_reverse_traits(obj, ptr, &mut coverage, &mut findings);
        }
        self.check_action_binding_reverse_traits(&mut coverage, &mut findings);
        for (ptr, msg) in findings {
            self.push(codes::UNBOUND_TRAIT, &ptr, msg);
        }
        coverage
    }

    fn check_object_reverse_traits(
        &self,
        obj: &str,
        ptr: &str,
        coverage: &mut TraitCoverage,
        findings: &mut Vec<(String, String)>,
    ) {
        let mut missing = Vec::new();
        let mut require = |covered: bool, label: String| {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if covered {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push(label);
            }
        };
        if self.ontology.implements_or_extends(obj, APPROVAL_ANCESTORS) {
            let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::ApprovalGate { object_type, .. } if self.matches_object(object_type, obj)));
            require(ok, "ApprovalGate".to_owned());
        }
        let measure_props = self
            .ontology
            .object_measure_properties(obj, &self.owner.scope);
        if !measure_props.is_empty() {
            for prop in &measure_props {
                let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::MeasureDisplay { object_type, property, .. } if self.matches_object(object_type, obj) && property == prop));
                require(ok, format!("MeasureDisplay({prop})"));
            }
        } else if self.ontology.is_measure_object(obj, &self.owner.scope) {
            let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::MeasureDisplay { object_type, .. } if self.matches_object(object_type, obj)));
            require(ok, "MeasureDisplay".to_owned());
        }
        if self.ontology.is_interval_object(obj, &self.owner.scope) {
            let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::IntervalView { object_type, .. } if self.matches_object(object_type, obj)));
            require(ok, "IntervalView".to_owned());
        }
        if self
            .ontology
            .implements_or_extends(obj, PROVENANCE_ANCESTORS)
        {
            let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::ProvenanceTrigger { object_type, .. } if self.matches_object(object_type, obj)));
            require(ok, "ProvenanceTrigger".to_owned());
        }
        for (prop_id, _) in self
            .ontology
            .consumption
            .effective_lifecycles(obj, &self.owner.scope)
        {
            let ok = self.any_anchor(|a| matches!(a, UiSemanticAnchor::LifecycleBadge { object_type, lifecycle_property, .. } if self.matches_object(object_type, obj) && lifecycle_property == prop_id.as_str()));
            require(ok, format!("LifecycleBadge({})", prop_id.as_str()));
        }
        let cons = self.ontology.consumption.effective_object_consumption(obj);
        if cons >= ConsumptionMode::Affine {
            require(
                self.has_action_trigger_for_object(obj),
                format!("ActionTrigger({})", cons.as_str()),
            );
        }
        if !missing.is_empty() {
            findings.push((
                ptr.to_owned(),
                format!("widget references ontology type {obj:?} without required UiSemanticAnchor(s): {}", missing.join(", ")),
            ));
        }
    }

    fn check_action_binding_reverse_traits(
        &self,
        coverage: &mut TraitCoverage,
        findings: &mut Vec<(String, String)>,
    ) {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for bnd in &self.ux.action_bindings {
            let ent = counts.entry(bnd.action.id.as_str()).or_insert(0);
            *ent = ent.saturating_add(1);
        }
        let triggers: BTreeSet<&str> = self
            .ux
            .semantic_anchors
            .iter()
            .filter_map(|anc| {
                if let UiSemanticAnchor::ActionTrigger { action_id, .. } = anc {
                    Some(action_id.as_str())
                } else {
                    None
                }
            })
            .collect();
        for (ix, bnd) in self.ux.action_bindings.iter().enumerate() {
            let Some(root) = self
                .ontology
                .resolve_action_by_ref(&bnd.action.id, &bnd.action.version)
            else {
                continue;
            };
            let Some(target) = self.ontology.action_root_target_object(root) else {
                continue;
            };
            let cons = self
                .ontology
                .consumption
                .effective_object_consumption(&target);
            if cons >= ConsumptionMode::Affine {
                let unique = counts.get(bnd.action.id.as_str()).copied() == Some(1);
                let covered = BTreeSet::contains(&triggers, bnd.binding_id.as_str())
                    || (unique && BTreeSet::contains(&triggers, bnd.action.id.as_str()));
                if !covered {
                    coverage.required_traits = coverage.required_traits.saturating_add(1);
                    let msg = format!(
                        "widget binds action {:?} targeting {:?} object type {target:?} without a matching ActionTrigger UiSemanticAnchor",
                        bnd.binding_id,
                        cons.as_str()
                    );
                    findings.push((format!("/payload/ux/actionBindings/{ix}"), msg));
                }
            }
        }
    }

    pub(super) fn check_raw_value_escapes(&mut self) {
        let referenced = collect_referenced_objects(self.ux, self.ontology);
        let mut unsealed = BTreeSet::new();
        for obj in referenced.keys() {
            for prop in self
                .ontology
                .object_measure_properties(obj, &self.owner.scope)
            {
                let sealed = self.any_anchor(|a| matches!(a, UiSemanticAnchor::MeasureDisplay { object_type, property, binds_unit_or_currency: true, .. } if self.matches_object(object_type, obj) && property == &prop));
                if !sealed {
                    unsealed.insert(prop);
                }
            }
        }
        let cat_map: BTreeMap<&str, &WidgetCatalogEntry> = self
            .ux
            .catalog
            .iter()
            .map(|en| (en.entry_id.as_str(), en))
            .collect();
        let mut findings = Vec::new();
        for (ix, page) in self.ux.pages.iter().enumerate() {
            let base = format!("/payload/ux/pages/{ix}");
            scan_node_escapes(
                &page.root,
                &format!("{base}/root"),
                &cat_map,
                &unsealed,
                &mut findings,
            );
            if let Some(mach) = &page.machine {
                for (ti, tr) in mach.transitions.iter().enumerate() {
                    let tp = format!("{base}/machine/transitions/{ti}");
                    if let Some(gd) = &tr.guard {
                        scan_program_escape(gd, &format!("{tp}/guard"), &mut findings);
                    }
                    for (fld, expr) in &tr.assign {
                        scan_program_escape(expr, &format!("{tp}/assign/{fld}"), &mut findings);
                    }
                }
            }
        }
        for (ix, bnd) in self.ux.action_bindings.iter().enumerate() {
            for (nm, expr) in &bnd.input_mapping {
                scan_program_escape(
                    expr,
                    &format!("/payload/ux/actionBindings/{ix}/inputMapping/{nm}"),
                    &mut findings,
                );
            }
        }
        for (ix, pl) in self.ux.action_placements.iter().enumerate() {
            if let Some(cond) = &pl.enabled_when {
                scan_program_escape(
                    &cond.expression,
                    &format!("/payload/ux/actionPlacements/{ix}/enabledWhen/expression"),
                    &mut findings,
                );
            }
        }
        for (ix, ov) in self.ux.overrides.iter().enumerate() {
            if let WidgetOverrideValue::Visibility { condition } = &ov.value {
                scan_program_escape(
                    &condition.expression,
                    &format!("/payload/ux/overrides/{ix}/value/condition/expression"),
                    &mut findings,
                );
            }
        }
        for (ptr, msg) in findings {
            self.push(codes::RAW_VALUE_ESCAPE, &ptr, msg);
        }
    }

    fn matches_object(&self, anchor_obj: &str, target: &str) -> bool {
        let resolved = self.ontology.resolve_object_name(anchor_obj);
        resolved == target || self.ontology.is_subtype_of(target, &resolved)
    }

    fn any_anchor(&self, pred: impl Fn(&UiSemanticAnchor) -> bool) -> bool {
        self.ux.semantic_anchors.iter().any(pred)
    }

    fn has_action_trigger_for_object(&self, target: &str) -> bool {
        let direct = self.any_anchor(|anchor| {
            let UiSemanticAnchor::ActionTrigger {
                action_id,
                object_type,
                ..
            } = anchor
            else {
                return false;
            };
            object_type
                .as_deref()
                .is_some_and(|decl| self.matches_object(decl, target))
                || self
                    .ontology
                    .resolve_action(self.owner, self.ux, action_id)
                    .and_then(|rt| self.ontology.action_root_target_object(rt))
                    .is_some_and(|res| self.matches_object(&res, target))
        });
        if direct {
            return true;
        }
        let lineage: BTreeSet<String> = self
            .ontology
            .consumption
            .object_lineage_names(target)
            .into_iter()
            .collect();
        super::linear::has_navigated_peer_action_trigger(
            self.owner,
            self.ux,
            self.ontology,
            &lineage,
        )
    }
}

pub(super) fn collect_referenced_objects(
    ux: &WidgetUx,
    ontology: &OntologyPool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut record = |raw: &str, pointer: String| {
        let resolved = ontology.resolve_object_name(raw);
        if ontology.consumption.object(&resolved).is_some()
            || ontology.consumption.interface(&resolved).is_some()
        {
            out.entry(resolved).or_insert(pointer);
        }
    };
    for (ix, bnd) in ux.data_bindings.iter().enumerate() {
        record(&bnd.object.id, format!("/payload/ux/dataBindings/{ix}"));
    }
    for (ix, pg) in ux.pages.iter().enumerate() {
        if let Some(vw) = &pg.view {
            let sp = format!("/payload/ux/pages/{ix}/view/subject");
            if let WidgetViewSubject::ObjectType { object } = &vw.subject {
                record(&object.id, sp);
            } else if let WidgetViewSubject::Action { action } = &vw.subject
                && let Some(rt) = ontology.resolve_action_by_ref(&action.id, &action.version)
                && let Some(tg) = ontology.action_root_target_object(rt)
            {
                record(&tg, sp);
            }
        }
        if let Some(mach) = &pg.machine
            && let Some(lc) = &mach.lifecycle
        {
            record(
                &lc.object_type,
                format!("/payload/ux/pages/{ix}/machine/lifecycle"),
            );
        }
    }
    for (ix, bnd) in ux.action_bindings.iter().enumerate() {
        if let Some(rt) = ontology.resolve_action_by_ref(&bnd.action.id, &bnd.action.version)
            && let Some(tg) = ontology.action_root_target_object(rt)
        {
            record(&tg, format!("/payload/ux/actionBindings/{ix}"));
        }
    }
    for (ix, anc) in ux.semantic_anchors.iter().enumerate() {
        let raw = match anc {
            UiSemanticAnchor::MeasureDisplay { object_type, .. }
            | UiSemanticAnchor::IntervalView { object_type, .. }
            | UiSemanticAnchor::ApprovalGate { object_type, .. }
            | UiSemanticAnchor::LifecycleBadge { object_type, .. }
            | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => Some(object_type.as_str()),
            UiSemanticAnchor::ActionTrigger { object_type, .. } => object_type.as_deref(),
        };
        if let Some(nm) = raw {
            record(nm, format!("/payload/ux/semanticAnchors/{ix}"));
        }
    }
    out
}

fn scan_node_escapes(
    node: &WidgetNode,
    pointer: &str,
    catalog_by_id: &BTreeMap<&str, &WidgetCatalogEntry>,
    unsealed: &BTreeSet<String>,
    out: &mut Vec<(String, String)>,
) {
    if let WidgetComponent::Catalog { entry, props, .. } = &node.component {
        let custom = catalog_by_id
            .get(entry.entry_id.as_str())
            .is_some_and(|en| {
                matches!(
                    en.trust,
                    WidgetTrust::ContractChecked | WidgetTrust::OpaqueIsland
                )
            });
        for (prop_name, expr) in props {
            let prop_ptr = format!("{pointer}/component/props/{prop_name}");
            scan_program_escape(expr, &prop_ptr, out);
            if custom && !unsealed.is_empty() {
                for field in unsealed {
                    if program_accesses_member(expr, field) {
                        let msg = format!(
                            "custom catalog component {:?} reads unsealed measure property {field:?} in prop {prop_name:?}",
                            entry.entry_id
                        );
                        out.push((prop_ptr.clone(), msg));
                    }
                }
            }
        }
    }
    for (ix, child) in node.children.iter().enumerate() {
        scan_node_escapes(
            child,
            &format!("{pointer}/children/{ix}"),
            catalog_by_id,
            unsealed,
            out,
        );
    }
}

fn scan_program_escape(program: &CoreProgram, pointer: &str, out: &mut Vec<(String, String)>) {
    let (mut raw_found, mut agg_found) = (false, false);
    let mut collections: BTreeSet<ValueId> = BTreeSet::new();
    crate::widget_ux::each_binding(program, &mut |lt| {
        if let Op::Read { path } | Op::Exists { path } = &lt.op {
            if RAW_TOKENS.contains(&path.alias.as_str())
                || RAW_TOKENS.contains(&path.property.as_str())
                || path.hops.iter().any(|hp| RAW_TOKENS.contains(&hp.as_str()))
                || (path.alias == "input"
                    && (path.property.as_str() == "payload"
                        || path.hops.first().is_some_and(|hp| hp.as_str() == "payload")))
            {
                raw_found = true;
            }
            if matches!(&lt.op, Op::Read { .. })
                && (COLL_TOKENS.contains(&path.property.as_str())
                    || path
                        .hops
                        .iter()
                        .any(|hp| COLL_TOKENS.contains(&hp.as_str())))
            {
                collections.insert(lt.id);
            }
        } else if let Op::Field { field, .. } = &lt.op {
            if RAW_TOKENS.contains(&field.as_str()) {
                raw_found = true;
            }
            if COLL_TOKENS.contains(&field.as_str()) {
                collections.insert(lt.id);
            }
        } else if let Op::Unwrap { value } = &lt.op
            && BTreeSet::contains(&collections, value)
        {
            collections.insert(lt.id);
        } else if let Op::ListConcat { lhs, rhs } = &lt.op
            && (BTreeSet::contains(&collections, lhs) || BTreeSet::contains(&collections, rhs))
        {
            collections.insert(lt.id);
        } else if let Op::Fold { list, .. } = &lt.op
            && BTreeSet::contains(&collections, list)
        {
            agg_found = true;
        }
    });
    if raw_found {
        out.push((
            pointer.to_owned(),
            "expression accesses unsealed raw payload data instead of a typed semantic anchor"
                .to_owned(),
        ));
    }
    if agg_found {
        out.push((
            pointer.to_owned(),
            "expression performs client-side aggregation `fold(...)` over a domain collection"
                .to_owned(),
        ));
    }
}

fn program_accesses_member(program: &CoreProgram, member: &str) -> bool {
    let mut found = false;
    crate::widget_ux::each_binding(program, &mut |lt| {
        if found {
            return;
        }
        if let Op::Read { path } | Op::Exists { path } = &lt.op
            && (path.property.as_str() == member
                || path.hops.iter().any(|hp| hp.as_str() == member))
        {
            found = true;
        } else if let Op::Field { field, .. } = &lt.op
            && field == member
        {
            found = true;
        }
    });
    found
}
