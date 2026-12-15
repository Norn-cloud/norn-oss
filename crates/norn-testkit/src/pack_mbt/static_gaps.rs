//! Static Structural Gap Detector over admitted pack IR (no IO, no runtime cell).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_kernel::TypeCatalog;
use norn_kernel::pack_mbt_support::{
    AccessCondition, AccessIr, AccessRule, ActionEffectProgram, ActionRoot, ActionUiEffect,
    CoreProgram, LawResponse, ObjectTypeDef, PropertyType, ResourceCompareOp, ResourceOperand,
    UpsertWriteMode, WriteChange,
};

use super::coverage::is_effectively_immutable_with_catalog;
use super::{
    AdmittedPack, EvidenceLevel, action_call_object_type, bfs_from, effective_properties,
    object_type_ancestors, object_type_interfaces, prop_map, resolve_property_type_chain,
};

const REVERSAL_KEYWORDS: &[&str] = &[
    "reverse",
    "reversal",
    "void",
    "compensat",
    "refund",
    "credit_note",
    "storno",
];
const FINANCIAL_KEYWORDS: &[&str] = &[
    "posting", "journal", "ledger", "invoice", "payment", "payroll", "payout",
];
const ACTOR_FIELDS: &[&str] = &[
    "requester",
    "requestor",
    "creator",
    "created_by",
    "author",
    "authored_by",
    "submitter",
    "submitted_by",
    "initiator",
    "initiated_by",
    "owner",
    "actor",
    "preparer",
    "prepared_by",
];

/// Severity of a detected structural gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GapSeverity {
    Defect,
    Question,
}

/// One typed finding emitted by [`analyze_static_gaps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuralGap {
    DeadEndNonTerminalState {
        object_type: String,
        lifecycle: String,
        state: String,
    },
    UnreachableState {
        object_type: String,
        lifecycle: String,
        state: String,
    },
    OrphanField {
        object_type: String,
        property: String,
        referenced_in: Vec<String>,
    },
    ImmutableFinancialMissingReversal {
        object_type: String,
        reason: String,
    },
    ImmutableFinancialUnverifiedReversal {
        object_type: String,
        candidate_action_id: String,
        reason: String,
    },
    HighImpactActionMissingSod {
        action_id: String,
        object_type: Option<String>,
        reason: String,
    },
    TransitionWithoutAction {
        object_type: String,
        lifecycle: String,
        transition_id: String,
    },
}

impl StructuralGap {
    /// Returns whether this finding is a defect or an explicit policy question.
    #[must_use]
    pub const fn severity(&self) -> GapSeverity {
        match self {
            Self::DeadEndNonTerminalState { .. }
            | Self::UnreachableState { .. }
            | Self::OrphanField { .. }
            | Self::ImmutableFinancialMissingReversal { .. }
            | Self::TransitionWithoutAction { .. } => GapSeverity::Defect,
            Self::HighImpactActionMissingSod { .. }
            | Self::ImmutableFinancialUnverifiedReversal { .. } => GapSeverity::Question,
        }
    }

    /// Honest evidence classification for this check.
    #[must_use]
    pub const fn evidence(&self) -> EvidenceLevel {
        match self {
            Self::DeadEndNonTerminalState { .. } | Self::UnreachableState { .. } => {
                EvidenceLevel::ExhaustiveFinite
            }
            Self::OrphanField { .. }
            | Self::ImmutableFinancialMissingReversal { .. }
            | Self::ImmutableFinancialUnverifiedReversal { .. }
            | Self::HighImpactActionMissingSod { .. }
            | Self::TransitionWithoutAction { .. } => EvidenceLevel::Structural,
        }
    }
}

/// One immutable financial/ledger object type with a verified compensating action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedFinancialReversal {
    pub object_type: String,
    pub action_id: String,
    pub compensation_action_id: String,
}

/// Complete output of the Static Structural Gap Detector for one pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticGapReport {
    pub pack_name: String,
    pub gaps: Vec<StructuralGap>,
    pub verified_financial_reversals: Vec<VerifiedFinancialReversal>,
}

impl StaticGapReport {
    /// Returns all structural defects (excluding open policy questions).
    #[must_use]
    pub fn defects(&self) -> Vec<&StructuralGap> {
        self.gaps
            .iter()
            .filter(|g| g.severity() == GapSeverity::Defect)
            .collect()
    }
    /// Returns all explicit policy questions (such as missing `SoD` policies).
    #[must_use]
    pub fn questions(&self) -> Vec<&StructuralGap> {
        self.gaps
            .iter()
            .filter(|g| g.severity() == GapSeverity::Question)
            .collect()
    }
}

impl fmt::Display for StaticGapReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "StaticGapReport({}): {} total ({} defects, {} questions)",
            self.pack_name,
            self.gaps.len(),
            self.defects().len(),
            self.questions().len()
        )?;
        for gap in &self.gaps {
            writeln!(
                f,
                "  [{:?} | {}] {:?}",
                gap.severity(),
                gap.evidence().as_str(),
                gap
            )?;
        }
        Ok(())
    }
}

/// Runs all static structural gap detectors on `pack`'s resolved effective catalog.
#[must_use]
pub fn analyze_static_gaps(pack: &AdmittedPack) -> StaticGapReport {
    let (mut gaps, mut verified_financial_reversals) = (Vec::new(), Vec::new());
    let extra = [action_call_object_type()];
    let catalog = pack.type_catalog(&extra);
    let written = collect_action_written_fields(pack);
    let tr_actions: BTreeSet<_> = pack
        .actions
        .iter()
        .filter_map(|a| {
            let Some(ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                ..
            }) = &a.root.effect_program
            else {
                return None;
            };
            Some((
                object_kind.clone(),
                lifecycle.as_str().to_owned(),
                transition.as_str().to_owned(),
            ))
        })
        .collect();
    for ty in &pack.object_types {
        detect_lifecycle_gaps(pack, &catalog, ty, &tr_actions, &mut gaps);
        detect_orphan_fields(pack, &catalog, ty, &written, &mut gaps);
        detect_financial_reversal_gap(
            pack,
            &catalog,
            ty,
            &mut gaps,
            &mut verified_financial_reversals,
        );
    }
    detect_high_impact_sod_questions(pack, &mut gaps);
    StaticGapReport {
        pack_name: pack.name.clone(),
        gaps,
        verified_financial_reversals,
    }
}

fn enum_states_for(pack: &AdmittedPack, ty: &ObjectTypeDef, prop: &str) -> Vec<String> {
    let shared = pack.shared_props();
    let Some(p) = effective_properties(pack, ty)
        .into_iter()
        .find(|p| p.id.as_str() == prop)
    else {
        return Vec::new();
    };
    let PropertyType::Enum { values } = resolve_property_type_chain(p.property_type, &shared)
    else {
        return Vec::new();
    };
    values.iter().map(|v| v.value.clone()).collect()
}

fn detect_lifecycle_gaps(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    tr_actions: &BTreeSet<(String, String, String)>,
    out: &mut Vec<StructuralGap>,
) {
    let ty_name = ty.name.as_str();
    for lc in catalog.lifecycles(&ty.name).into_values() {
        let prop = lc.property.as_str();
        let reachable = bfs_from(&lc, &lc.initial);
        let terminal: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
        for state in enum_states_for(pack, ty, prop) {
            if !reachable.contains_key(&state) {
                out.push(StructuralGap::UnreachableState {
                    object_type: ty_name.into(),
                    lifecycle: prop.into(),
                    state: state.clone(),
                });
            }
            let exits = lc
                .transitions
                .iter()
                .any(|t| t.from.iter().any(|s| s == &state) && t.to != state);
            if !terminal.contains(state.as_str()) && !exits {
                out.push(StructuralGap::DeadEndNonTerminalState {
                    object_type: ty_name.into(),
                    lifecycle: prop.into(),
                    state,
                });
            }
        }
        for tr in &lc.transitions {
            let key = (ty_name.into(), prop.into(), tr.id.as_str().into());
            if tr.trigger.is_none() && !tr_actions.contains(&key) {
                out.push(StructuralGap::TransitionWithoutAction {
                    object_type: key.0,
                    lifecycle: key.1,
                    transition_id: key.2,
                });
            }
        }
    }
}

fn collect_action_written_fields(pack: &AdmittedPack) -> BTreeMap<String, BTreeSet<String>> {
    let mut written: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for action in &pack.actions {
        let Some(effect) = &action.root.effect_program else {
            continue;
        };
        let entry = written
            .entry(effect.target().object_kind.to_owned())
            .or_default();
        match effect {
            ActionEffectProgram::UpsertInputObject { .. } => {
                if let Some(props) = prop_map(&action.root.input_schema) {
                    entry.extend(props.keys().cloned());
                }
            }
            ActionEffectProgram::FireTransition {
                lifecycle,
                accept_receipt,
                set_fields,
                ..
            } => {
                entry.insert(lifecycle.as_str().to_owned());
                entry.extend(set_fields.keys().map(|p| p.as_str().to_owned()));
                if let Some(r) = accept_receipt {
                    entry.insert(r.digest_property.as_str().to_owned());
                    entry.extend(r.result_bindings.keys().map(|p| p.as_str().to_owned()));
                }
            }
            ActionEffectProgram::MutateParentWithRows {
                parent_values_field,
                ..
            } => {
                let props = prop_map(&action.root.input_schema).and_then(|p| {
                    p.get(parent_values_field)?
                        .as_object()?
                        .get("properties")?
                        .as_object()
                });
                if let Some(p) = props {
                    entry.extend(p.keys().cloned());
                }
            }
        }
    }
    for (ty, fields) in &pack.mapping_writes {
        written
            .entry(ty.clone())
            .or_default()
            .extend(fields.iter().cloned());
    }
    written
}

fn collect_referenced_fields(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
) -> BTreeMap<String, Vec<String>> {
    let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rec = |prog: &CoreProgram, src: String, hops: bool| {
        for p in prog.read_paths() {
            if p.alias != "self" {
                continue;
            }
            let field = if hops {
                p.hops
                    .first()
                    .map_or_else(|| p.property.as_str(), |h| h.0.as_str())
            } else if p.hops.is_empty() {
                p.property.as_str()
            } else {
                continue;
            };
            refs.entry(field.to_owned()).or_default().push(src.clone());
        }
    };
    for lc in catalog.lifecycles(&ty.name).into_values() {
        for tr in &lc.transitions {
            for g in &tr.guards {
                rec(
                    g,
                    format!("guard:{}.{}", lc.property.as_str(), tr.id.as_str()),
                    false,
                );
            }
        }
    }
    let chain = object_type_ancestors(pack, ty);
    let ifaces = object_type_interfaces(pack, &chain);
    let mut seen_inv = BTreeSet::new();
    for inv in chain
        .iter()
        .flat_map(|d| &d.invariants)
        .chain(ifaces.iter().flat_map(|o| &o.invariants))
    {
        if seen_inv.insert(inv.id.as_str()) {
            rec(
                &inv.rule.program,
                format!("invariant:{}", inv.id.as_str()),
                false,
            );
        }
    }
    let mut subjects: BTreeSet<&str> = ifaces.iter().map(|o| o.name.as_str()).collect();
    for d in &chain {
        subjects.insert(d.name.as_str());
        for iface in &d.implements {
            subjects.insert(iface.as_str());
        }
    }
    let gov_ids: Option<BTreeSet<String>> = catalog
        .governing_laws(&ty.name)
        .ok()
        .map(|envs| envs.into_iter().map(|e| e.artifact_id.clone()).collect());
    for (idx, law) in pack.laws.iter().enumerate() {
        let applies = subjects.contains(law.subject.as_str())
            || gov_ids.as_ref().is_some_and(|ids| {
                pack.law_envelopes
                    .get(idx)
                    .is_some_and(|e| ids.contains(&e.artifact_id))
            });
        if !applies {
            continue;
        }
        if let Some(cond) = &law.condition {
            rec(cond, format!("law:{}:condition", law.id), true);
        }
        if let LawResponse::Predicate { expression } = &law.response {
            rec(expression, format!("law:{}:response", law.id), true);
        }
    }
    refs
}

fn detect_orphan_fields(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    written_fields: &BTreeMap<String, BTreeSet<String>>,
    out: &mut Vec<StructuralGap>,
) {
    let ty_name = ty.name.as_str();
    let empty = BTreeSet::new();
    let written = written_fields.get(ty_name).unwrap_or(&empty);
    let refs = collect_referenced_fields(pack, catalog, ty);
    let lc_props: BTreeSet<String> = catalog
        .lifecycles(&ty.name)
        .into_keys()
        .map(|p| p.as_str().to_owned())
        .collect();
    for p in effective_properties(pack, ty) {
        let name = p.id.as_str();
        if p.is_read_only() || p.default.is_some() || lc_props.contains(name) {
            continue;
        }
        if let Some(sources) = refs.get(name)
            && !written.contains(name)
        {
            let referenced_in: Vec<_> = sources
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            out.push(StructuralGap::OrphanField {
                object_type: ty_name.into(),
                property: name.into(),
                referenced_in,
            });
        }
    }
}

fn is_financial_or_ledger_type(pack: &AdmittedPack, ty: &ObjectTypeDef) -> Option<String> {
    if ty.accounting_leg.is_some() {
        return Some("declares accountingLeg".into());
    }
    for iface in &ty.implements {
        if matches!(
            iface.as_str(),
            "core.LedgerEffect" | "core.Claim" | "core.EconomicEvent" | "canon.Settlement"
        ) {
            return Some(format!("implements {}", iface.as_str()));
        }
    }
    let lower = ty.name.local_name().to_ascii_lowercase();
    if let Some(kw) = FINANCIAL_KEYWORDS.iter().find(|&&kw| lower.contains(kw)) {
        return Some(format!("financial/ledger entity name contains '{kw}'"));
    }
    effective_properties(pack, ty).into_iter().find_map(|p| {
        matches!(p.property_type, PropertyType::Ref { name, .. } if name.as_str().contains("money"))
            .then(|| format!("carries money property '{}'", p.id.as_str()))
    })
}

fn action_touches(a: &ActionRoot, ty: &str) -> bool {
    a.writes.iter().any(|w| w.entity_kind == ty)
        || a.effect_program
            .as_ref()
            .is_some_and(|e| e.target().object_kind == ty)
}

fn detect_financial_reversal_gap(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    out: &mut Vec<StructuralGap>,
    verified: &mut Vec<VerifiedFinancialReversal>,
) {
    let has_imm_lc = catalog
        .lifecycles(&ty.name)
        .values()
        .any(|lc| !lc.immutable.is_empty());
    if !is_effectively_immutable_with_catalog(pack, catalog, ty) && !has_imm_lc {
        return;
    }
    let Some(reason) = is_financial_or_ledger_type(pack, ty) else {
        return;
    };
    let ty_name = ty.name.as_str();
    let mut heuristic = None;
    for action in pack
        .actions
        .iter()
        .filter(|a| action_touches(&a.root, ty_name))
    {
        if let Some(comp) = &action.root.compensation
            && let Some(t) = pack
                .actions
                .iter()
                .find(|c| c.root.action_id == comp.action_id)
            && (action_touches(&t.root, ty_name)
                || (t.root.create_links.iter().any(|l| l.target_type == ty_name)
                    && (!t.root.writes.is_empty() || t.root.effect_program.is_some())))
        {
            verified.push(VerifiedFinancialReversal {
                object_type: ty_name.into(),
                action_id: action.root.action_id.clone(),
                compensation_action_id: t.root.action_id.clone(),
            });
            return;
        }
        let lower = action.root.action_id.to_ascii_lowercase();
        if heuristic.is_none() && REVERSAL_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            heuristic = Some(action.root.action_id.clone());
        }
    }
    if let Some(candidate_action_id) = heuristic {
        out.push(StructuralGap::ImmutableFinancialUnverifiedReversal {
            object_type: ty_name.into(),
            candidate_action_id,
            reason: format!("immutable financial/ledger type ({reason}) has a reversal-named action but no explicit resolved `compensation` declaration; confirm reversal semantics"),
        });
    } else {
        out.push(StructuralGap::ImmutableFinancialMissingReversal {
            object_type: ty_name.into(),
            reason: format!("immutable financial/ledger type ({reason}) has no declared compensating action resolving in the pack"),
        });
    }
}

fn high_impact_reason(action: &ActionRoot, target_imm: bool) -> Option<String> {
    let ui = action.effective_ui_effects();
    if ui.contains(&ActionUiEffect::Irreversible) {
        return Some("declared irreversible uiEffect".into());
    }
    if ui.contains(&ActionUiEffect::Destructive)
        || action
            .writes
            .iter()
            .any(|w| w.change == WriteChange::Deleted)
    {
        return Some("destructive or deleting write".into());
    }
    if ui.iter().any(|e| matches!(e, ActionUiEffect::Money { .. })) {
        return Some("declared monetary effect".into());
    }
    let plain_create = !target_imm
        && action.quantity_effect.is_none()
        && matches!(
            action.effect_program,
            Some(ActionEffectProgram::UpsertInputObject {
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            })
        );
    let receipt_tr = matches!(
        action.effect_program,
        Some(ActionEffectProgram::FireTransition {
            accept_receipt: Some(_),
            ..
        })
    );
    if plain_create || receipt_tr {
        return None;
    }
    let verb = action
        .action_id
        .rsplit('.')
        .next()
        .unwrap_or(action.action_id.as_str())
        .to_ascii_lowercase();
    verb.split(['_', '-'])
        .find(|t| {
            matches!(
                *t,
                "approve"
                    | "promote"
                    | "retire"
                    | "post"
                    | "pay"
                    | "payout"
                    | "dispatch"
                    | "settle"
                    | "activate"
                    | "release"
                    | "void"
                    | "reverse"
            )
        })
        .map(|t| format!("high-impact action verb '{t}'"))
}

fn rule_enforces_sod(rule: &AccessRule) -> bool {
    rule.all_of.iter().any(|cond| {
        let AccessCondition::Resource(res) = cond else {
            return false;
        };
        let ResourceOperand::PrincipalAttribute(pa) = &res.value else {
            return false;
        };
        let (lr, lp) = (
            res.name.to_ascii_lowercase(),
            pa.principal_attribute.to_ascii_lowercase(),
        );
        res.op == ResourceCompareOp::Ne
            && ACTOR_FIELDS.iter().any(|kw| lr.contains(kw))
            && matches!(
                lp.as_str(),
                "id" | "subject_id"
                    | "subjectid"
                    | "actor_id"
                    | "actorid"
                    | "user_id"
                    | "userid"
                    | "principal_id"
            )
    })
}

fn action_has_sod_policy(policies: &[AccessIr], action_id: &str) -> bool {
    let rules: Vec<_> = policies
        .iter()
        .flat_map(|p| &p.rules)
        .filter(|r| r.actions.iter().any(|a| a == action_id))
        .collect();
    !rules.is_empty() && rules.iter().all(|r| rule_enforces_sod(r))
}

fn detect_high_impact_sod_questions(pack: &AdmittedPack, out: &mut Vec<StructuralGap>) {
    let imm: BTreeSet<&str> = pack
        .object_types
        .iter()
        .filter(|t| t.immutable)
        .map(|t| t.name.as_str())
        .collect();
    for action in &pack.actions {
        let target_imm = action
            .root
            .effect_program
            .as_ref()
            .is_some_and(|e| imm.contains(e.target().object_kind));
        let Some(reason) = high_impact_reason(&action.root, target_imm) else {
            continue;
        };
        if action.root.independent_of.is_empty()
            && !action_has_sod_policy(&pack.access_policies, &action.root.action_id)
        {
            out.push(StructuralGap::HighImpactActionMissingSod {
                action_id: action.root.action_id.clone(),
                object_type: action.root.effect_program.as_ref().map(|e| e.target().object_kind.to_owned()),
                reason: format!("high-impact action ({reason}) has no separation-of-duties (requester != approver) AccessIR rule; confirm whether SoD is required"),
            });
        }
    }
}
