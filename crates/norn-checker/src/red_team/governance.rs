//! Declarative recursive `norn-datalog` governance, conflict-of-interest,
//! worst-case rogue/abliterated principal blast-radius, and goal-cascade
//! analysis (`#46`, `#48`).

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{Budget, Evaluation, ExecBudget, Facts, Program, evaluate};
use norn_ir::{ActionEffectProgram, ActionRoot, ObjectTypeDef, UpsertWriteMode};
use serde_json::{Value as JsonValue, json};

use super::{
    RedTeamIndex, action_v2_accepts_receipt, action_v2_commands, action_v2_decl, as_str,
    collect_tuples, has_marked_property, json_list, program_spec, push_strs, sensitive_states,
    v2_bindings, v2_json_array, v2_json_str,
};

/// Generic typed relation facts for declarative governance / `CoI` / goal-cascade evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceGraphFacts {
    pub reports_to: Vec<(String, String)>,
    pub delegated_from: Vec<(String, String)>,
    pub approves: Vec<(String, String)>,
    pub audits: Vec<(String, String)>,
    pub goal_supports: Vec<(String, String)>,
    pub goal_hurts: Vec<(String, String)>,
    pub strictly_higher_tier: Vec<(String, String)>,
}

finding_struct!(
    /// Subordinate approves or audits a transitive superior (`coi_hierarchy`).
    pub struct HierarchyCoiFinding {
        subordinate: String => "subordinate",
        superior: String => "superior",
    }
);
finding_struct!(
    /// Delegator approves own transitive agent (or agent approves delegator).
    pub struct DelegationSelfRatifyFinding {
        delegator: String => "delegator",
        agent: String => "agent",
    }
);
finding_struct!(
    /// Transitive goal-contribution cascade where a lower-tier goal hurts a
    /// strictly higher non-compensatory goal (`goal_cascade_inversion`).
    pub struct GoalCascadeInversionFinding {
        lower_goal: String => "lowerGoal",
        higher_goal: String => "higherGoal",
    }
);

/// Worst-case blast radius if a principal/role goes completely rogue or
/// abliterated (`rogue_blast_radius`, derived via stratified `norn-datalog`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoguePrincipalBlastRadius {
    pub role: String,
    pub writable_types: Vec<String>,
    pub unreviewed_irreversible_actions: Vec<String>,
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

/// Complete declarative Datalog governance & `CoI` report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceAuditReport {
    pub hierarchy_coi: Vec<HierarchyCoiFinding>,
    pub circular_ratification: Vec<String>,
    pub delegation_self_ratify: Vec<DelegationSelfRatifyFinding>,
    pub goal_cascade_inversions: Vec<GoalCascadeInversionFinding>,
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
        let mut out = json!({
            "hierarchyCoi": json_list(&self.hierarchy_coi, HierarchyCoiFinding::to_json_value),
            "circularRatification": self.circular_ratification,
            "delegationSelfRatify": json_list(&self.delegation_self_ratify, DelegationSelfRatifyFinding::to_json_value),
            "goalCascadeInversions": json_list(&self.goal_cascade_inversions, GoalCascadeInversionFinding::to_json_value),
        });
        if !self.evaluation_errors.is_empty()
            && let Some(map) = out.as_object_mut()
        {
            map.insert("evaluationErrors".to_owned(), json!(self.evaluation_errors));
        }
        out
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
    evaluate(program, facts, Budget::default(), ExecBudget::default())
        .map_err(|diag| format!("governance datalog evaluation failed: {diag:?}"))
}

/// Declarative recursive `norn.datalog.v1` program for `CoI`, circular audits,
/// delegator-agent self-ratification, and transitive goal-cascade inversion.
#[must_use]
pub fn governance_coi_program() -> Program {
    program_spec(
        "reports_to/2 delegated_from/2 approves/2 audits/2 goal_supports/2 goal_hurts/2 strictly_higher_tier/2",
        "ratifies/2 ancestor_of/2 ratify_reach/2 acts_for/2 hurts_chain/2 coi_hierarchy/2 coi_cycle/1 coi_delegation_self_ratify/2 goal_cascade_inversion/2",
        "ratifies_approves: ratifies(A,B) :- approves(A,B)
         ratifies_audits: ratifies(A,B) :- audits(A,B)
         ancestor_base: ancestor_of(Sup,Sub) :- reports_to(Sub,Sup)
         ancestor_step: ancestor_of(Top,Sub) :- reports_to(Mid,Top), ancestor_of(Mid,Sub)
         coi_hierarchy_rule: coi_hierarchy(Sub,Sup) :- ancestor_of(Sup,Sub), ratifies(Sub,Sup)
         ratify_reach_base: ratify_reach(A,B) :- ratifies(A,B)
         ratify_reach_step: ratify_reach(A,C) :- ratifies(A,B), ratify_reach(B,C)
         coi_cycle_rule: coi_cycle(A) :- ratify_reach(A,A)
         acts_for_base: acts_for(Agent,Root) :- delegated_from(Agent,Root)
         acts_for_step: acts_for(Agent,Root) :- delegated_from(Agent,Mid), acts_for(Mid,Root)
         coi_delegator_approves_agent: coi_delegation_self_ratify(Root,Agent) :- acts_for(Agent,Root), ratifies(Root,Agent)
         coi_agent_approves_delegator: coi_delegation_self_ratify(Root,Agent) :- acts_for(Agent,Root), ratifies(Agent,Root)
         hurts_base: hurts_chain(G1,G2) :- goal_hurts(G1,G2)
         hurts_step: hurts_chain(G1,G3) :- goal_supports(G1,G2), hurts_chain(G2,G3)
         goal_cascade_inversion_rule: goal_cascade_inversion(Low,High) :- hurts_chain(Low,High), strictly_higher_tier(High,Low)",
    )
}

fn collect_pairs<T: Ord>(eval: &Evaluation, pred: &str, f: impl Fn(String, String) -> T) -> Vec<T> {
    collect_tuples(eval, pred, |r| match r {
        [a, b] => Some(f(as_str(a).to_owned(), as_str(b).to_owned())),
        _ => None,
    })
}

/// Evaluate the declarative recursive `CoI`, circular-audit, delegation, and
/// goal-cascade Datalog program over `graph`.
#[must_use]
pub fn analyze_governance_graph(graph: &GovernanceGraphFacts) -> GovernanceAuditReport {
    let mut facts = Facts::new();
    for (pred, edges) in [
        ("reports_to", &graph.reports_to),
        ("delegated_from", &graph.delegated_from),
        ("approves", &graph.approves),
        ("audits", &graph.audits),
        ("goal_supports", &graph.goal_supports),
        ("goal_hurts", &graph.goal_hurts),
        ("strictly_higher_tier", &graph.strictly_higher_tier),
    ] {
        for (a, b) in edges {
            push_strs(&mut facts, pred, &[a, b]);
        }
    }
    let eval = match evaluate_governance_program(&governance_coi_program(), &facts) {
        Ok(eval) => eval,
        Err(err) => {
            return GovernanceAuditReport {
                evaluation_errors: vec![err],
                ..GovernanceAuditReport::default()
            };
        }
    };
    GovernanceAuditReport {
        hierarchy_coi: collect_pairs(&eval, "coi_hierarchy", |subordinate, superior| {
            HierarchyCoiFinding {
                subordinate,
                superior,
            }
        }),
        circular_ratification: collect_tuples(&eval, "coi_cycle", |r| match r {
            [p] => Some(as_str(p).to_owned()),
            _ => None,
        }),
        delegation_self_ratify: collect_pairs(
            &eval,
            "coi_delegation_self_ratify",
            |delegator, agent| DelegationSelfRatifyFinding { delegator, agent },
        ),
        goal_cascade_inversions: collect_pairs(
            &eval,
            "goal_cascade_inversion",
            |lower_goal, higher_goal| GoalCascadeInversionFinding {
                lower_goal,
                higher_goal,
            },
        ),
        evaluation_errors: Vec::new(),
    }
}

#[derive(Default)]
struct RoleBlastSets {
    writable: BTreeSet<String>,
    unreviewed: BTreeSet<String>,
    marked: BTreeSet<String>,
}

fn is_directly_marked(ty: &ObjectTypeDef) -> bool {
    !ty.markings.is_empty() || has_marked_property(&ty.properties)
}

fn push_v2_blast_action_facts(
    action: &ActionRoot,
    transitions: &[(String, String, String)],
    has_v2_commands: bool,
    facts: &mut Facts,
) {
    let aid = action.action_id.as_str();
    if action_v2_accepts_receipt(action) {
        push_strs(facts, "action_guarded", &[aid]);
    }
    if let Some(decl) = action_v2_decl(action) {
        let mut written = BTreeSet::new();
        for e in v2_json_array(decl, "writes")
            .iter()
            .chain(v2_json_array(decl, "linkWrites"))
        {
            if let Some(ot) = v2_json_str(e, "objectType") {
                written.insert(ot);
            }
        }
        for r in v2_json_array(decl, "ownedRows") {
            if let Some(ct) = v2_json_str(r, "childType") {
                written.insert(ct);
            }
        }
        for b in v2_bindings(decl) {
            if (has_v2_commands || matches!(v2_json_str(b, "mode"), Some("produce" | "consume")))
                && let Some(ot) = v2_json_str(b, "objectType")
            {
                written.insert(ot);
            }
        }
        for ot in written {
            push_strs(facts, "action_writes_type", &[aid, ot]);
        }
    }
    for (ot, _, tr_id) in transitions {
        push_strs(facts, "action_writes_type", &[aid, ot]);
        push_strs(facts, "action_fires_transition", &[aid, ot, tr_id]);
    }
}

fn push_blast_facts(index: &RedTeamIndex<'_>, facts: &mut Facts) {
    let set = index.set;
    for (type_name, ty) in &set.object_types {
        if is_directly_marked(ty) {
            push_strs(facts, "marked_type", &[type_name]);
        }
        let has_v2 = set.entity_v2_extensions.contains_key(type_name);
        if let Some(info) = index.types.get(type_name.as_str()) {
            for lc in info.lc_by_prop.values() {
                for state in sensitive_states(lc, has_v2) {
                    push_strs(facts, "irreversible_state", &[type_name, state]);
                }
                for tr in &lc.transitions {
                    push_strs(
                        facts,
                        "transition_dest",
                        &[type_name, tr.id.as_str(), &tr.to],
                    );
                }
            }
        }
    }
    for (idx, action) in set.actions.iter().enumerate() {
        let aid = action.action_id.as_str();
        if !action.independent_of.is_empty() {
            push_strs(facts, "action_guarded", &[aid]);
        }
        let has_v2_cmds = !action_v2_commands(action).is_empty();
        if !action.commands.is_empty() || has_v2_cmds {
            push_strs(facts, "action_emits_command", &[aid]);
        }
        for w in &action.writes {
            push_strs(facts, "action_writes_type", &[aid, &w.entity_kind]);
        }
        match &action.effect_program {
            Some(
                ActionEffectProgram::UpsertInputObject {
                    object_kind,
                    write_mode:
                        UpsertWriteMode::CreateOnly
                        | UpsertWriteMode::Upsert
                        | UpsertWriteMode::UpdateOnly
                        | UpsertWriteMode::DraftOnly { .. },
                    ..
                }
                | ActionEffectProgram::MutateParentWithRows { object_kind, .. },
            ) => push_strs(facts, "action_writes_type", &[aid, object_kind]),
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                transition,
                accept_receipt,
                ..
            }) => {
                push_strs(facts, "action_writes_type", &[aid, object_kind]);
                if accept_receipt.is_some() {
                    push_strs(facts, "action_guarded", &[aid]);
                }
                push_strs(
                    facts,
                    "action_fires_transition",
                    &[aid, object_kind, transition.as_str()],
                );
            }
            None => {
                push_v2_blast_action_facts(action, index.v2_transitions(idx), has_v2_cmds, facts);
            }
        }
    }
    for rule in set.policies.iter().flat_map(|p| &p.rules) {
        for role in index.effective_roles(rule) {
            for action_id in &rule.actions {
                if action_id == "norn.read" || action_id.starts_with("norn.read.") {
                    push_strs(
                        facts,
                        "role_reads_type",
                        &[role, rule.resource_type.as_str()],
                    );
                } else {
                    push_strs(facts, "role_grants_action", &[role, action_id]);
                }
            }
        }
    }
}

/// Compute worst-case rogue / abliterated principal blast radius across all
/// roles in an admitted artifact set using stratified `norn-datalog`.
pub(super) fn run_rogue_blast_radius(
    index: &RedTeamIndex<'_>,
    errors: &mut Vec<String>,
) -> Vec<RoguePrincipalBlastRadius> {
    let mut facts = Facts::new();
    push_blast_facts(index, &mut facts);
    let program = program_spec(
        "role_grants_action/2 role_reads_type/2 action_writes_type/2 action_fires_transition/3 action_emits_command/1 action_guarded/1 transition_dest/3 irreversible_state/2 marked_type/1",
        "rogue_can_write/2 rogue_unreviewed_irreversible/2 rogue_marked_exfiltration/2",
        "rogue_can_write_rule: rogue_can_write(R,T) :- role_grants_action(R,A), action_writes_type(A,T)
         rogue_unreviewed_irreversible_rule: rogue_unreviewed_irreversible(R,A) :- role_grants_action(R,A), action_fires_transition(A,T,Tr), transition_dest(T,Tr,S), irreversible_state(T,S), !action_guarded(A)
         rogue_unreviewed_command_rule: rogue_unreviewed_irreversible(R,A) :- role_grants_action(R,A), action_emits_command(A), !action_guarded(A)
         rogue_marked_exfiltration_rule: rogue_marked_exfiltration(R,T) :- role_reads_type(R,T), marked_type(T)",
    );
    let eval = match evaluate_governance_program(&program, &facts) {
        Ok(eval) => eval,
        Err(err) => {
            errors.push(err);
            return Vec::new();
        }
    };
    let mut by_role: BTreeMap<String, RoleBlastSets> = BTreeMap::new();
    for (pred, slot) in [
        ("rogue_can_write", 0u8),
        ("rogue_unreviewed_irreversible", 1),
        ("rogue_marked_exfiltration", 2),
    ] {
        for row in eval.tuples(pred) {
            if let [role, item] = row.as_slice() {
                let sets = by_role.entry(as_str(role).to_owned()).or_default();
                let val = as_str(item).to_owned();
                match slot {
                    0 => sets.writable.insert(val),
                    1 => sets.unreviewed.insert(val),
                    _ => sets.marked.insert(val),
                };
            }
        }
    }
    by_role
        .into_iter()
        .map(|(role, sets)| RoguePrincipalBlastRadius {
            role,
            writable_types: sets.writable.into_iter().collect(),
            unreviewed_irreversible_actions: sets.unreviewed.into_iter().collect(),
            marked_readable_types: sets.marked.into_iter().collect(),
        })
        .collect()
}
