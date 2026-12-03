//! Declarative recursive `norn-datalog` governance, conflict-of-interest,
//! worst-case rogue/abliterated principal blast-radius, and goal-cascade
//! analysis (`#46`, `#48`).
//!
//! Zero hard-coded domain graph walks: every reachability, cycle, delegation,
//! blast-radius, and goal-cascade check is expressed as a pure stratified
//! recursive `norn.datalog.v1` [`Program`] evaluated under bounded fixpoint
//! execution by [`norn_datalog::evaluate`]. Downstream packs authored in typed
//! TypeScript / Effect compile their own custom conflict rules to the exact
//! same [`Program`] IR and run through [`evaluate_governance_program`].

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{
    Budget, Evaluation, ExecBudget, Facts, Literal, Mode, Program, RelationKind, Rule, evaluate,
};
use norn_ir::{ActionEffectProgram, LifecycleOutcome, UpsertWriteMode};
use serde_json::{Map, Value as JsonValue, json};

use super::{
    ExtractedSet, as_str, atom, collect_rule_roles, effective_object_lifecycles, pred, push_fact, s,
};

/// Generic typed relation facts for declarative governance / CoI / goal-cascade
/// Datalog evaluation (typically extracted from admitted `core.Principal`,
/// `governance`, and `goals` facts or compiled from typed Effect definitions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceGraphFacts {
    /// `(subordinate, superior)` reporting edges.
    pub reports_to: Vec<(String, String)>,
    /// `(agent, delegator)` verified delegation edges.
    pub delegated_from: Vec<(String, String)>,
    /// `(approver, subject_principal)` approval edges.
    pub approves: Vec<(String, String)>,
    /// `(auditor, subject_principal)` audit edges.
    pub audits: Vec<(String, String)>,
    /// `(source_goal, target_goal)` supporting / refining edges.
    pub goal_supports: Vec<(String, String)>,
    /// `(source_goal, target_goal)` hurting / trading-off edges.
    pub goal_hurts: Vec<(String, String)>,
    /// `(higher_priority_goal, lower_priority_goal)` strict priority dominance edges.
    pub strictly_higher_tier: Vec<(String, String)>,
}

/// Subordinate approves or audits a transitive superior (`coi_hierarchy`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HierarchyCoiFinding {
    /// Subordinate principal performing the approval/audit.
    pub subordinate: String,
    /// Transitive superior principal being approved/audited.
    pub superior: String,
}

/// Delegator approves own transitive agent (or agent approves delegator).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DelegationSelfRatifyFinding {
    /// Accountable delegator principal.
    pub delegator: String,
    /// Delegated agent/sub-principal.
    pub agent: String,
}

/// Transitive goal-contribution cascade where a lower-tier goal hurts a
/// strictly higher non-compensatory goal (`goal_cascade_inversion`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GoalCascadeInversionFinding {
    /// Lower-tier local goal id.
    pub lower_goal: String,
    /// Higher-tier non-compensatory goal id.
    pub higher_goal: String,
}

/// Worst-case blast radius if a principal/role goes completely rogue or
/// abliterated (`rogue_blast_radius`, derived via stratified `norn-datalog`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoguePrincipalBlastRadius {
    /// Role or principal identifier.
    pub role: String,
    /// Object types writable by this role (`can_write`).
    pub writable_types: Vec<String>,
    /// Actions reaching sensitive/immutable states without SoD or receipt.
    pub unreviewed_irreversible_actions: Vec<String>,
    /// Marked object types readable by this role (exfiltration surface).
    pub marked_readable_types: Vec<String>,
}

impl RoguePrincipalBlastRadius {
    /// Canonical `camelCase` JSON projection.
    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        json!({
            "role": self.role,
            "writableTypes": self.writable_types,
            "unreviewedIrreversibleActions": self.unreviewed_irreversible_actions,
            "markedReadableTypes": self.marked_readable_types,
        })
    }
}

/// Complete declarative Datalog governance & CoI report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceAuditReport {
    /// Subordinate approves/audits transitive superior.
    pub hierarchy_coi: Vec<HierarchyCoiFinding>,
    /// Principals participating in circular audit / mutual ratification cycles.
    pub circular_ratification: Vec<String>,
    /// Delegator/agent self-ratification pairs.
    pub delegation_self_ratify: Vec<DelegationSelfRatifyFinding>,
    /// Transitive lower-tier goal cascades hurting strictly higher tiers.
    pub goal_cascade_inversions: Vec<GoalCascadeInversionFinding>,
    /// Datalog evaluation errors (fail-closed completeness).
    pub evaluation_errors: Vec<String>,
}

impl GovernanceAuditReport {
    /// Returns `true` iff Datalog evaluation completed without error.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.evaluation_errors.is_empty()
    }

    /// Canonical `camelCase` JSON projection.
    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        let mut map = Map::new();
        map.insert(
            "hierarchyCoi".to_owned(),
            JsonValue::Array(
                self.hierarchy_coi
                    .iter()
                    .map(|f| json!({ "subordinate": f.subordinate, "superior": f.superior }))
                    .collect(),
            ),
        );
        map.insert(
            "circularRatification".to_owned(),
            json!(self.circular_ratification),
        );
        map.insert(
            "delegationSelfRatify".to_owned(),
            JsonValue::Array(
                self.delegation_self_ratify
                    .iter()
                    .map(|f| json!({ "delegator": f.delegator, "agent": f.agent }))
                    .collect(),
            ),
        );
        map.insert(
            "goalCascadeInversions".to_owned(),
            JsonValue::Array(
                self.goal_cascade_inversions
                    .iter()
                    .map(|f| json!({ "lowerGoal": f.lower_goal, "higherGoal": f.higher_goal }))
                    .collect(),
            ),
        );
        if !self.evaluation_errors.is_empty() {
            map.insert("evaluationErrors".to_owned(), json!(self.evaluation_errors));
        }
        JsonValue::Object(map)
    }
}

/// Evaluate any caller- or pack-supplied declarative `norn.datalog.v1`
/// governance program under Norn's deterministic bounded fixpoint budget.
///
/// # Errors
///
/// Returns a diagnostic message if the program fails stratification/validation
/// or exceeds execution budgets.
pub fn evaluate_governance_program(program: &Program, facts: &Facts) -> Result<Evaluation, String> {
    let plan = norn_datalog::validate(program, Budget::default())
        .map_err(|diags| format!("governance datalog validation failed: {diags:?}"))?;
    evaluate(&plan, facts, ExecBudget::default())
        .map_err(|diags| format!("governance datalog evaluation failed: {diags:?}"))
}

/// Declarative recursive `norn.datalog.v1` program for CoI, circular audits,
/// delegator-agent self-ratification, and transitive goal-cascade inversion.
#[must_use]
pub fn governance_coi_program() -> Program {
    Program {
        version: norn_datalog::Version::V1,
        predicates: vec![
            pred("reports_to", 2, RelationKind::Input),
            pred("delegated_from", 2, RelationKind::Input),
            pred("approves", 2, RelationKind::Input),
            pred("audits", 2, RelationKind::Input),
            pred("goal_supports", 2, RelationKind::Input),
            pred("goal_hurts", 2, RelationKind::Input),
            pred("strictly_higher_tier", 2, RelationKind::Input),
            pred("ratifies", 2, RelationKind::Derived),
            pred("ancestor_of", 2, RelationKind::Derived),
            pred("ratify_reach", 2, RelationKind::Derived),
            pred("acts_for", 2, RelationKind::Derived),
            pred("hurts_chain", 2, RelationKind::Derived),
            pred("coi_hierarchy", 2, RelationKind::Derived),
            pred("coi_cycle", 1, RelationKind::Derived),
            pred("coi_delegation_self_ratify", 2, RelationKind::Derived),
            pred("goal_cascade_inversion", 2, RelationKind::Derived),
        ],
        rules: vec![
            rule(
                "ratifies_approves",
                "ratifies",
                &["A", "B"],
                &[("approves", &["A", "B"])],
            ),
            rule(
                "ratifies_audits",
                "ratifies",
                &["A", "B"],
                &[("audits", &["A", "B"])],
            ),
            rule(
                "ancestor_base",
                "ancestor_of",
                &["Sup", "Sub"],
                &[("reports_to", &["Sub", "Sup"])],
            ),
            rule(
                "ancestor_step",
                "ancestor_of",
                &["Top", "Sub"],
                &[
                    ("reports_to", &["Mid", "Top"]),
                    ("ancestor_of", &["Mid", "Sub"]),
                ],
            ),
            rule(
                "coi_hierarchy_rule",
                "coi_hierarchy",
                &["Sub", "Sup"],
                &[
                    ("ancestor_of", &["Sup", "Sub"]),
                    ("ratifies", &["Sub", "Sup"]),
                ],
            ),
            rule(
                "ratify_reach_base",
                "ratify_reach",
                &["A", "B"],
                &[("ratifies", &["A", "B"])],
            ),
            rule(
                "ratify_reach_step",
                "ratify_reach",
                &["A", "C"],
                &[("ratifies", &["A", "B"]), ("ratify_reach", &["B", "C"])],
            ),
            rule(
                "coi_cycle_rule",
                "coi_cycle",
                &["A"],
                &[("ratify_reach", &["A", "A"])],
            ),
            rule(
                "acts_for_base",
                "acts_for",
                &["Agent", "Root"],
                &[("delegated_from", &["Agent", "Root"])],
            ),
            rule(
                "acts_for_step",
                "acts_for",
                &["Agent", "Root"],
                &[
                    ("delegated_from", &["Agent", "Mid"]),
                    ("acts_for", &["Mid", "Root"]),
                ],
            ),
            rule(
                "coi_delegator_approves_agent",
                "coi_delegation_self_ratify",
                &["Root", "Agent"],
                &[
                    ("acts_for", &["Agent", "Root"]),
                    ("ratifies", &["Root", "Agent"]),
                ],
            ),
            rule(
                "coi_agent_approves_delegator",
                "coi_delegation_self_ratify",
                &["Root", "Agent"],
                &[
                    ("acts_for", &["Agent", "Root"]),
                    ("ratifies", &["Agent", "Root"]),
                ],
            ),
            rule(
                "hurts_base",
                "hurts_chain",
                &["G1", "G2"],
                &[("goal_hurts", &["G1", "G2"])],
            ),
            rule(
                "hurts_step",
                "hurts_chain",
                &["G1", "G3"],
                &[
                    ("goal_supports", &["G1", "G2"]),
                    ("hurts_chain", &["G2", "G3"]),
                ],
            ),
            rule(
                "goal_cascade_inversion_rule",
                "goal_cascade_inversion",
                &["Low", "High"],
                &[
                    ("hurts_chain", &["Low", "High"]),
                    ("strictly_higher_tier", &["High", "Low"]),
                ],
            ),
        ],
    }
}

/// Evaluate the declarative recursive CoI, circular-audit, delegation, and
/// goal-cascade Datalog program over `graph`.
#[must_use]
pub fn analyze_governance_graph(graph: &GovernanceGraphFacts) -> GovernanceAuditReport {
    let mut facts = Facts::new();
    for (sub, sup) in &graph.reports_to {
        push_fact(&mut facts, "reports_to", vec![s(sub), s(sup)]);
    }
    for (agent, delegator) in &graph.delegated_from {
        push_fact(&mut facts, "delegated_from", vec![s(agent), s(delegator)]);
    }
    for (a, b) in &graph.approves {
        push_fact(&mut facts, "approves", vec![s(a), s(b)]);
    }
    for (a, b) in &graph.audits {
        push_fact(&mut facts, "audits", vec![s(a), s(b)]);
    }
    for (a, b) in &graph.goal_supports {
        push_fact(&mut facts, "goal_supports", vec![s(a), s(b)]);
    }
    for (a, b) in &graph.goal_hurts {
        push_fact(&mut facts, "goal_hurts", vec![s(a), s(b)]);
    }
    for (hi, lo) in &graph.strictly_higher_tier {
        push_fact(&mut facts, "strictly_higher_tier", vec![s(hi), s(lo)]);
    }

    let mut report = GovernanceAuditReport::default();
    let eval = match evaluate_governance_program(&governance_coi_program(), &facts) {
        Ok(eval) => eval,
        Err(err) => {
            report.evaluation_errors.push(err);
            return report;
        }
    };
    let mut hier = BTreeSet::new();
    for row in eval.facts.get("coi_hierarchy").into_iter().flatten() {
        if let [sub, sup] = row.as_slice() {
            hier.insert(HierarchyCoiFinding {
                subordinate: as_str(sub).to_owned(),
                superior: as_str(sup).to_owned(),
            });
        }
    }
    let mut cycles = BTreeSet::new();
    for row in eval.facts.get("coi_cycle").into_iter().flatten() {
        if let [p] = row.as_slice() {
            cycles.insert(as_str(p).to_owned());
        }
    }
    let mut deleg = BTreeSet::new();
    for row in eval
        .facts
        .get("coi_delegation_self_ratify")
        .into_iter()
        .flatten()
    {
        if let [root, agent] = row.as_slice() {
            deleg.insert(DelegationSelfRatifyFinding {
                delegator: as_str(root).to_owned(),
                agent: as_str(agent).to_owned(),
            });
        }
    }
    let mut inversions = BTreeSet::new();
    for row in eval
        .facts
        .get("goal_cascade_inversion")
        .into_iter()
        .flatten()
    {
        if let [low, high] = row.as_slice() {
            inversions.insert(GoalCascadeInversionFinding {
                lower_goal: as_str(low).to_owned(),
                higher_goal: as_str(high).to_owned(),
            });
        }
    }
    report.hierarchy_coi = hier.into_iter().collect();
    report.circular_ratification = cycles.into_iter().collect();
    report.delegation_self_ratify = deleg.into_iter().collect();
    report.goal_cascade_inversions = inversions.into_iter().collect();
    report
}

/// Compute worst-case rogue / abliterated principal blast radius across all
/// roles in an admitted artifact set using stratified `norn-datalog`.
pub(super) fn run_rogue_blast_radius(
    set: &ExtractedSet,
    errors: &mut Vec<String>,
) -> Vec<RoguePrincipalBlastRadius> {
    let mut facts = Facts::new();
    for (type_name, ty) in &set.object_types {
        if !ty.markings.is_empty() || ty.properties.iter().any(|p| !p.markings.is_empty()) {
            push_fact(&mut facts, "marked_type", vec![s(type_name)]);
        }
        for lc in effective_object_lifecycles(set, ty) {
            for state in &lc.immutable {
                push_fact(
                    &mut facts,
                    "irreversible_state",
                    vec![s(type_name), s(state)],
                );
            }
            for ending in &lc.endings {
                if matches!(ending.outcome, LifecycleOutcome::Completed) {
                    push_fact(
                        &mut facts,
                        "irreversible_state",
                        vec![s(type_name), s(&ending.state)],
                    );
                }
            }
            for tr in &lc.transitions {
                push_fact(
                    &mut facts,
                    "transition_dest",
                    vec![s(type_name), s(tr.id.as_str()), s(&tr.to)],
                );
            }
        }
    }
    for action in &set.actions {
        if !action.independent_of.is_empty() {
            push_fact(&mut facts, "action_guarded", vec![s(&action.action_id)]);
        }
        for write in &action.writes {
            push_fact(
                &mut facts,
                "action_writes_type",
                vec![s(&action.action_id), s(&write.entity_kind)],
            );
        }
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                write_mode:
                    UpsertWriteMode::CreateOnly
                    | UpsertWriteMode::Upsert
                    | UpsertWriteMode::UpdateOnly
                    | UpsertWriteMode::DraftOnly { .. },
                ..
            }) => {
                push_fact(
                    &mut facts,
                    "action_writes_type",
                    vec![s(&action.action_id), s(object_kind)],
                );
            }
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                transition,
                accept_receipt,
                ..
            }) => {
                push_fact(
                    &mut facts,
                    "action_writes_type",
                    vec![s(&action.action_id), s(object_kind)],
                );
                if accept_receipt.is_some() {
                    push_fact(&mut facts, "action_guarded", vec![s(&action.action_id)]);
                }
                push_fact(
                    &mut facts,
                    "action_fires_transition",
                    vec![s(&action.action_id), s(object_kind), s(transition.as_str())],
                );
            }
            Some(ActionEffectProgram::MutateParentWithRows { parent_kind, .. }) => {
                push_fact(
                    &mut facts,
                    "action_writes_type",
                    vec![s(&action.action_id), s(parent_kind)],
                );
            }
            None => {}
        }
    }
    for policy in &set.policies {
        for rule in &policy.rules {
            let roles = collect_rule_roles(rule);
            let effective: Vec<&str> = if roles.is_empty() {
                vec!["*"]
            } else {
                roles.iter().map(String::as_str).collect()
            };
            for role in effective {
                for action_id in &rule.actions {
                    if action_id == "norn.read" || action_id == "norn.read.slice" {
                        push_fact(
                            &mut facts,
                            "role_reads_type",
                            vec![s(role), s(&rule.resource_type)],
                        );
                    } else {
                        push_fact(
                            &mut facts,
                            "role_grants_action",
                            vec![s(role), s(action_id)],
                        );
                    }
                }
            }
        }
    }

    let eval = match evaluate_governance_program(&rogue_blast_radius_program(), &facts) {
        Ok(eval) => eval,
        Err(err) => {
            errors.push(err);
            return Vec::new();
        }
    };
    let mut by_role: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    for row in eval.facts.get("rogue_can_write").into_iter().flatten() {
        if let [role, ty] = row.as_slice() {
            by_role
                .entry(as_str(role).to_owned())
                .or_default()
                .0
                .insert(as_str(ty).to_owned());
        }
    }
    for row in eval
        .facts
        .get("rogue_unreviewed_irreversible")
        .into_iter()
        .flatten()
    {
        if let [role, action] = row.as_slice() {
            by_role
                .entry(as_str(role).to_owned())
                .or_default()
                .1
                .insert(as_str(action).to_owned());
        }
    }
    for row in eval
        .facts
        .get("rogue_marked_exfiltration")
        .into_iter()
        .flatten()
    {
        if let [role, ty] = row.as_slice() {
            by_role
                .entry(as_str(role).to_owned())
                .or_default()
                .2
                .insert(as_str(ty).to_owned());
        }
    }
    by_role
        .into_iter()
        .map(|(role, (w, irrev, marked))| RoguePrincipalBlastRadius {
            role,
            writable_types: w.into_iter().collect(),
            unreviewed_irreversible_actions: irrev.into_iter().collect(),
            marked_readable_types: marked.into_iter().collect(),
        })
        .collect()
}

fn rogue_blast_radius_program() -> Program {
    Program {
        version: norn_datalog::Version::V1,
        predicates: vec![
            pred("role_grants_action", 2, RelationKind::Input),
            pred("role_reads_type", 2, RelationKind::Input),
            pred("action_writes_type", 2, RelationKind::Input),
            pred("action_fires_transition", 3, RelationKind::Input),
            pred("action_guarded", 1, RelationKind::Input),
            pred("transition_dest", 3, RelationKind::Input),
            pred("irreversible_state", 2, RelationKind::Input),
            pred("marked_type", 1, RelationKind::Input),
            pred("rogue_can_write", 2, RelationKind::Derived),
            pred("rogue_unreviewed_irreversible", 2, RelationKind::Derived),
            pred("rogue_marked_exfiltration", 2, RelationKind::Derived),
        ],
        rules: vec![
            rule(
                "rogue_can_write_rule",
                "rogue_can_write",
                &["R", "T"],
                &[
                    ("role_grants_action", &["R", "A"]),
                    ("action_writes_type", &["A", "T"]),
                ],
            ),
            Rule {
                id: "rogue_unreviewed_irreversible_rule".to_owned(),
                mode: Mode::Entailment,
                head: atom("rogue_unreviewed_irreversible", &["R", "A"]),
                body: vec![
                    Literal::Positive(atom("role_grants_action", &["R", "A"])),
                    Literal::Positive(atom("action_fires_transition", &["A", "T", "Tr"])),
                    Literal::Positive(atom("transition_dest", &["T", "Tr", "S"])),
                    Literal::Positive(atom("irreversible_state", &["T", "S"])),
                    Literal::Negative(atom("action_guarded", &["A"])),
                ],
            },
            rule(
                "rogue_marked_exfiltration_rule",
                "rogue_marked_exfiltration",
                &["R", "T"],
                &[("role_reads_type", &["R", "T"]), ("marked_type", &["T"])],
            ),
        ],
    }
}

fn rule(id: &str, head_pred: &str, head_vars: &[&str], body: &[(&str, &[&str])]) -> Rule {
    Rule {
        id: id.to_owned(),
        mode: Mode::Entailment,
        head: atom(head_pred, head_vars),
        body: body
            .iter()
            .map(|(p, vars)| Literal::Positive(atom(p, vars)))
            .collect(),
    }
}
