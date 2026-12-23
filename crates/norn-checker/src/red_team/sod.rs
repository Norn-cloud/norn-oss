mod audit_stamp;
mod classify;
mod count;
mod cycle_binding;
mod emergency_stop;
mod prior_approval;
mod stop_restrictiveness;
mod term_immutability;
mod v2_creators;
mod v2_guard;
mod v2_predicates;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{
    Budget, ExecBudget, Facts, Literal, Mode, Program, RelationKind, Rule, evaluate,
};
use norn_ir::access::{
    AccessCondition, AccessRule, ResourceCompareOp, ResourceOperand, SeparationOfDutiesDecl,
};
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::{ActionEffectProgram, ActionRoot, UpsertWriteMode, WriteChange};

use super::{
    ExtractedSet, SelfRatifiableFinding, action_v2_accepts_receipt, action_v2_decl, as_str, atom,
    collect_rule_roles, effective_object_lifecycles, effective_protected_props,
    is_principal_identity_attr, pred, push_fact, s, v2_action_transitions, v2_json_array,
    v2_json_get, v2_json_str,
};
pub(super) use audit_stamp::{audit_stamp_props, writes_host_stamp};
use classify::{LifecyclePaths, classify_finding, sensitive_states, trace_path};
use emergency_stop::{EmergencyStopAnalysis, analyze_emergency_stops};
use prior_approval::{DirectSodFacts, PriorApprovalAnalysis, analyze_prior_approvals};
use v2_creators::V2CreatorAnalysis;

fn policy_subject(action: &ActionRoot) -> Option<String> {
    if let Some(ActionEffectProgram::FireTransition { object_kind, .. }) = &action.effect_program {
        return (action_v2_decl(action).is_none() && action.synchronous_rule.is_none())
            .then(|| object_kind.clone());
    }
    let decl = v2_creators::is_pure_v2_action(action)?;
    let contract = v2_json_get(decl, "contract")?
        .decode::<ActionContractV2>()
        .ok()?;
    if contract.action_id != action.action_id {
        return None;
    }
    let primary = BindingMode::PRIMARY_ORDER.into_iter().find_map(|mode| {
        contract
            .bindings
            .iter()
            .find(|binding| binding.mode == mode)
    })?;
    if primary.mode == BindingMode::Produce {
        return None;
    }
    let mut names = BTreeSet::new();
    for binding in &contract.bindings {
        if !names.insert(&binding.name)
            || (binding.name != primary.name && binding.object_type == primary.object_type)
        {
            return None;
        }
    }
    Some(primary.object_type.as_str().to_owned())
}

fn sod_protected_props<'a>(
    set: &'a ExtractedSet,
    ty: &'a norn_ir::ObjectTypeDef,
    v2_actor_props: &'a BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<&'a str> {
    let mut props = effective_protected_props(set, ty);
    if let Some(host_props) = v2_actor_props.get(ty.name.as_str()) {
        props.extend(host_props.iter().map(String::as_str));
    }
    props
}

fn rule_has_sod(
    set: &ExtractedSet,
    rule: &AccessRule,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let Some(ty) = set.object_types.get(rule.resource_type.as_str()) else {
        return false;
    };
    let protected_props = sod_protected_props(set, ty, v2_actor_props);
    if protected_props.is_empty() {
        return false;
    }
    rule.all_of.iter().any(|cond| {
        matches!(
            cond,
            AccessCondition::Resource(res)
                if matches!(res.op, ResourceCompareOp::Ne)
                    && BTreeSet::contains(&protected_props, res.name.as_str())
                    && matches!(
                        &res.value,
                        ResourceOperand::PrincipalAttribute(pa)
                            if is_principal_identity_attr(&pa.principal_attribute)
                    )
        )
    })
}

fn has_v2_actor_tracking(
    set: &ExtractedSet,
    ty: &norn_ir::ObjectTypeDef,
    tracked_types: &BTreeSet<String>,
) -> bool {
    let mut current = Some(ty);
    for _ in 0..=set.object_types.len() {
        let Some(cur) = current else {
            break;
        };
        if BTreeSet::contains(tracked_types, cur.name.as_str()) {
            return true;
        }
        current = super::parent_object_type(set, cur);
    }
    false
}

fn collect_sod_entity_facts(
    set: &ExtractedSet,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
    actor_tracked_types: &BTreeSet<String>,
    verified_terminal_stops: &BTreeSet<(String, String, String)>,
    facts: &mut Facts,
) {
    for (type_name, ty) in &set.object_types {
        if !sod_protected_props(set, ty, v2_actor_props).is_empty()
            || has_v2_actor_tracking(set, ty, actor_tracked_types)
        {
            push_fact(facts, "protected_creator", vec![s(type_name)]);
        }
        for lc in effective_object_lifecycles(set, ty) {
            let lc_prop = lc.property.as_str();
            let v2 = set.entity_v2_extensions.contains_key(type_name);
            for (state, reason) in sensitive_states(lc, v2) {
                if reason == "v2 terminal"
                    && BTreeSet::contains(
                        verified_terminal_stops,
                        &(type_name.clone(), lc_prop.to_owned(), state.to_owned()),
                    )
                {
                    continue;
                }
                push_fact(
                    facts,
                    "sensitive_state",
                    vec![s(type_name), s(lc_prop), s(state)],
                );
            }
            for tr in &lc.transitions {
                push_fact(
                    facts,
                    "transition_target",
                    vec![s(type_name), s(lc_prop), s(tr.id.as_str()), s(&tr.to)],
                );
                for from in &tr.from {
                    push_fact(
                        facts,
                        "transition_edge",
                        vec![
                            s(type_name),
                            s(lc_prop),
                            s(tr.id.as_str()),
                            s(from),
                            s(&tr.to),
                        ],
                    );
                }
            }
        }
    }
}

struct SodCollection {
    facts: Facts,
    ambiguous: BTreeSet<String>,
    v2_creators: V2CreatorAnalysis,
    emergency_stops: EmergencyStopAnalysis,
    prior_approvals: PriorApprovalAnalysis,
    independent_decls: BTreeSet<(String, String)>,
    policy_sod_subjects: BTreeMap<String, BTreeSet<String>>,
}

fn collect_sod_facts(
    set: &ExtractedSet,
    invalid_counts: &mut Vec<(String, String)>,
) -> SodCollection {
    let ambiguous = ambiguous_actions(set);
    let v2_creators = v2_creators::analyze_v2_creators(set, &ambiguous);
    let emergency_stops = analyze_emergency_stops(set, &ambiguous, &v2_creators);
    let mut facts = Facts::new();
    collect_sod_entity_facts(
        set,
        &v2_creators.immutable_creator_props,
        &v2_creators.actor_tracked_types,
        &emergency_stops.verified_terminal_stops,
        &mut facts,
    );
    count::emit(set, &ambiguous, &v2_creators, &mut facts, invalid_counts);
    let mut acc = SodActionAccumulators {
        subjects: BTreeMap::new(),
        create_actions: BTreeMap::new(),
        transition_actions: BTreeMap::new(),
        direct: DirectSodFacts {
            independent: BTreeSet::new(),
            has_sod: BTreeSet::new(),
            transition_sod: BTreeSet::new(),
        },
        facts,
    };
    for action in &set.actions {
        collect_action_sod_facts(
            set,
            action,
            !BTreeSet::contains(&ambiguous, action.action_id.as_str()),
            &v2_creators.immutable_creator_props,
            &mut acc,
        );
    }
    let policy_sod_subjects = collect_sod_policy_facts(
        set,
        &v2_creators.immutable_creator_props,
        &acc.subjects,
        &acc.create_actions,
        &acc.transition_actions,
        &mut acc.direct.has_sod,
        &mut acc.facts,
    );
    let prior_approvals = analyze_prior_approvals(set, &ambiguous, &v2_creators, &acc.direct);
    emit_policy_credit_facts(&emergency_stops, &prior_approvals, &mut acc.facts);
    let independent_decls = collect_independent_decls(set);
    SodCollection {
        facts: acc.facts,
        ambiguous: ambiguous.into_iter().map(str::to_owned).collect(),
        v2_creators,
        emergency_stops,
        prior_approvals,
        independent_decls,
        policy_sod_subjects,
    }
}

struct SodActionAccumulators<'a> {
    subjects: BTreeMap<&'a str, String>,
    create_actions: BTreeMap<String, Vec<String>>,
    transition_actions: BTreeMap<String, Vec<(String, String, String)>>,
    direct: DirectSodFacts,
    facts: Facts,
}

fn collect_action_sod_facts<'a>(
    set: &'a ExtractedSet,
    action: &'a ActionRoot,
    unique: bool,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
    acc: &mut SodActionAccumulators<'a>,
) {
    if unique && let Some(subject) = policy_subject(action) {
        acc.subjects.insert(action.action_id.as_str(), subject);
    }
    if unique && !action.independent_of.is_empty() {
        push_fact(
            &mut acc.facts,
            "action_independent",
            vec![s(&action.action_id)],
        );
        acc.direct.independent.insert(action.action_id.clone());
    }
    match &action.effect_program {
        Some(ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode: UpsertWriteMode::CreateOnly | UpsertWriteMode::Upsert,
            ..
        }) => {
            acc.create_actions
                .entry(action.action_id.clone())
                .or_default()
                .push(object_kind.clone());
        }
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            accept_receipt,
            ..
        }) => {
            if unique && accept_receipt.is_some() {
                push_fact(&mut acc.facts, "uses_receipt", vec![s(&action.action_id)]);
            }
            push_fact(
                &mut acc.facts,
                "transition_action",
                vec![
                    s(&action.action_id),
                    s(object_kind),
                    s(lifecycle.as_str()),
                    s(transition.as_str()),
                ],
            );
            acc.transition_actions
                .entry(action.action_id.clone())
                .or_default()
                .push((
                    object_kind.clone(),
                    lifecycle.as_str().to_owned(),
                    transition.as_str().to_owned(),
                ));
        }
        Some(
            ActionEffectProgram::UpsertInputObject {
                write_mode: UpsertWriteMode::UpdateOnly | UpsertWriteMode::DraftOnly { .. },
                ..
            }
            | ActionEffectProgram::MutateParentWithRows { .. },
        ) => {}
        None => collect_v2_sod_action_facts(
            set,
            action,
            unique.then_some(immutable_creator_props),
            &mut acc.create_actions,
            &mut acc.transition_actions,
            &mut acc.direct.transition_sod,
            &mut acc.facts,
        ),
    }
}

fn emit_policy_credit_facts(
    emergency_stops: &EmergencyStopAnalysis,
    prior_approvals: &PriorApprovalAnalysis,
    facts: &mut Facts,
) {
    for (act, ty, lc, tr) in &prior_approvals.credited {
        push_fact(
            facts,
            "action_prior_approval",
            vec![s(act), s(ty), s(lc), s(tr)],
        );
    }
    for (act, ty, lc, tr) in &emergency_stops.credited {
        push_fact(
            facts,
            "action_emergency_stop",
            vec![s(act), s(ty), s(lc), s(tr)],
        );
    }
    for (ty, lc, tr) in &emergency_stops.authority_restorations {
        push_fact(facts, "authority_restore", vec![s(ty), s(lc), s(tr)]);
    }
}

fn collect_independent_decls(set: &ExtractedSet) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for policy in &set.policies {
        for decl in &policy.separation_of_duties {
            if let SeparationOfDutiesDecl::IndependentActor {
                action,
                resource_type,
                ..
            } = decl
            {
                out.insert((action.clone(), resource_type.as_str().to_owned()));
            }
        }
    }
    out
}

fn collect_v2_sod_action_facts(
    set: &ExtractedSet,
    action: &norn_ir::ActionRoot,
    immutable_creator_props: Option<&BTreeMap<String, BTreeSet<String>>>,
    create_actions: &mut BTreeMap<String, Vec<String>>,
    transition_actions: &mut BTreeMap<String, Vec<(String, String, String)>>,
    action_transition_sod: &mut BTreeSet<(String, String, String, String)>,
    facts: &mut Facts,
) {
    let transitions = v2_action_transitions(set, action);
    let v2_action = action_v2_decl(action);
    if v2_action.is_none() && transitions.is_empty() {
        return;
    }
    let guarded_transitions = immutable_creator_props
        .map_or_default(|props| v2_guard::v2_guarded_sod_transitions(set, action, props));
    if immutable_creator_props.is_some() && action_v2_accepts_receipt(action) {
        push_fact(facts, "uses_receipt", vec![s(&action.action_id)]);
    }
    let mut created = BTreeSet::new();
    if let Some(decl) = v2_action
        && let Some(contract) = v2_json_get(decl, "contract")
    {
        for binding in v2_json_array(contract, "bindings") {
            if v2_json_str(binding, "mode") == Some("produce")
                && let Some(object_type) = v2_json_str(binding, "objectType")
            {
                created.insert(object_type.to_owned());
            }
        }
    }
    for write in &action.writes {
        if write.change == WriteChange::Created {
            created.insert(write.entity_kind.clone());
        }
    }
    if !created.is_empty() {
        create_actions
            .entry(action.action_id.clone())
            .or_default()
            .extend(created);
    }
    if immutable_creator_props.is_some()
        && let [(ty, lc, tr)] = transitions.as_slice()
        && decision_credit(set, action, ty, lc, tr)
    {
        push_fact(
            facts,
            "decision_basis",
            vec![s(&action.action_id), s(ty), s(lc), s(tr)],
        );
    }
    for (object_type, lc_prop, tr_id) in transitions {
        if BTreeSet::contains(
            &guarded_transitions,
            &(object_type.clone(), lc_prop.clone(), tr_id.clone()),
        ) {
            action_transition_sod.insert((
                action.action_id.clone(),
                object_type.clone(),
                lc_prop.clone(),
                tr_id.clone(),
            ));
            push_fact(
                facts,
                "action_transition_sod",
                vec![
                    s(&action.action_id),
                    s(&object_type),
                    s(&lc_prop),
                    s(&tr_id),
                ],
            );
        }
        push_fact(
            facts,
            "transition_action",
            vec![
                s(&action.action_id),
                s(&object_type),
                s(&lc_prop),
                s(&tr_id),
            ],
        );
        transition_actions
            .entry(action.action_id.clone())
            .or_default()
            .push((object_type, lc_prop, tr_id));
    }
}

fn collect_sod_policy_facts(
    set: &ExtractedSet,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
    subjects: &BTreeMap<&str, String>,
    create_actions: &BTreeMap<String, Vec<String>>,
    transition_actions: &BTreeMap<String, Vec<(String, String, String)>>,
    action_has_sod: &mut BTreeSet<(String, String)>,
    facts: &mut Facts,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut seen_create_grant = BTreeSet::<(String, String)>::new();
    let mut policy_sod_subjects = BTreeMap::<String, BTreeSet<String>>::new();
    let mut all_policy_roles = BTreeSet::from(["*".to_owned()]);
    for policy in &set.policies {
        for rule in &policy.rules {
            all_policy_roles.extend(collect_rule_roles(rule));
        }
    }
    let mut coverage = BTreeMap::<&str, bool>::new();
    for (policy_index, policy) in set.policies.iter().enumerate() {
        for (idx, rule) in policy.rules.iter().enumerate() {
            let rule_key = format!("{policy_index}#{idx}");
            let explicit_roles = collect_rule_roles(rule);
            let effective_roles: Vec<&str> = if explicit_roles.is_empty() {
                all_policy_roles.iter().map(String::as_str).collect()
            } else {
                explicit_roles.iter().map(String::as_str).collect()
            };
            let sod = rule_has_sod(set, rule, v2_actor_props);
            for action_id in &rule.actions {
                if let Some(types) = create_actions.get(action_id) {
                    for ty in types {
                        for role in &effective_roles {
                            if seen_create_grant.insert(((*role).to_owned(), ty.clone())) {
                                push_fact(facts, "create_grant", vec![s(role), s(ty)]);
                            }
                        }
                    }
                }
                if let Some(transitions) = transition_actions.get(action_id) {
                    let subject = rule.resource_type.as_str();
                    if sod {
                        policy_sod_subjects
                            .entry(action_id.clone())
                            .or_default()
                            .insert(subject.to_owned());
                    }
                    let covered = sod
                        && subjects
                            .get(action_id.as_str())
                            .is_some_and(|ty| ty == subject);
                    coverage
                        .entry(action_id)
                        .and_modify(|all| *all &= covered)
                        .or_insert(covered);
                    if covered {
                        push_fact(
                            facts,
                            "rule_has_sod",
                            vec![s(&rule_key), s(action_id), s(subject)],
                        );
                    }
                    for (ty, lc, tr) in transitions {
                        for role in &effective_roles {
                            push_fact(
                                facts,
                                "transition_grant",
                                vec![s(&rule_key), s(role), s(action_id), s(ty), s(lc), s(tr)],
                            );
                        }
                    }
                }
            }
        }
    }
    for (action, covered) in coverage {
        if covered && let Some(subject) = subjects.get(action) {
            action_has_sod.insert((action.to_owned(), subject.clone()));
            push_fact(facts, "action_has_sod", vec![s(action), s(subject)]);
        }
    }
    policy_sod_subjects
}

fn decision_grant(set: &ExtractedSet, id: &str) -> bool {
    prior_approval::has_explicit_execution_grant(set, id)
        && !set
            .policies
            .iter()
            .flat_map(|p| &p.separation_of_duties)
            .any(|rule| match rule {
                SeparationOfDutiesDecl::IndependentActor { action: other, .. }
                | SeparationOfDutiesDecl::EmergencyStop { action: other, .. } => other == id,
                SeparationOfDutiesDecl::PriorApproval {
                    action: other,
                    approval_actions,
                    ..
                } => other == id || approval_actions.iter().any(|a| a == id),
            })
}

fn decision_credit(set: &ExtractedSet, action: &ActionRoot, ty: &str, lc: &str, tr: &str) -> bool {
    use norn_ir::v2::decision::DecisionBasis;
    let Some(decl) = v2_creators::is_pure_v2_action(action) else {
        return false;
    };
    let Some(basis) = v2_json_str(decl, "decisionBasis").and_then(DecisionBasis::parse) else {
        return false;
    };
    let Some(ext) = super::action_v2_ext(action) else {
        return false;
    };
    let Ok(raw) = serde_json::to_value(decl).map(crate::v2_ext::exact) else {
        return false;
    };
    if !crate::v2_ext::valid_decision_capability(&raw)
        || lc != "status"
        || !decision_grant(set, &action.action_id)
        || [ext, decl].into_iter().any(|part| {
            norn_ir::v2::review::EXCLUDED_REVIEW_EFFECTS
                .iter()
                .chain(&["review", "stateTransitions", "quantityEffects"])
                .any(|key| v2_json_get(part, key).is_some())
        })
        || action
            .writes
            .iter()
            .any(|w| w.change != WriteChange::Modified || w.entity_kind != ty)
    {
        return false;
    }
    let [write] = v2_json_array(decl, "writes") else {
        return false;
    };
    let Some(state) = v2_json_get(write, "rule").and_then(super::v2_written_enum_state) else {
        return false;
    };
    let Some(obj) = set.object_types.get(ty) else {
        return false;
    };
    let Some(life) = effective_object_lifecycles(set, obj)
        .into_iter()
        .find(|l| l.property.as_str() == lc)
    else {
        return false;
    };
    if !life
        .transitions
        .iter()
        .any(|t| t.id.as_str() == tr && t.to == state)
    {
        return false;
    }
    match basis {
        DecisionBasis::BeginCount | DecisionBasis::RecordCount => false,
        DecisionBasis::CompanyMandate | DecisionBasis::BranchMandate => true,
        DecisionBasis::RecordObservation => {
            state == "recorded"
                && crate::v2_ext::observation_only(&raw)
                && life.initial.len() == 1
                && life.transitions.len() == 1
                && life
                    .transitions
                    .iter()
                    .all(|t| t.from == life.initial && !t.from.contains(&t.to))
                && life.terminal.iter().any(|end| end == state)
                && !emergency_stop::policy_resource_props(set, ty).contains(lc)
        }
    }
}

fn sod_reachability_program() -> Program {
    Program {
        version: norn_datalog::Version::V1,
        predicates: vec![
            pred("protected_creator", 1, RelationKind::Input),
            pred("sensitive_state", 3, RelationKind::Input),
            pred("transition_edge", 5, RelationKind::Input),
            pred("transition_action", 4, RelationKind::Input),
            pred("action_independent", 1, RelationKind::Input),
            pred("action_has_sod", 2, RelationKind::Input),
            pred("action_transition_sod", 4, RelationKind::Input),
            pred("decision_basis", 4, RelationKind::Input),
            pred("action_prior_approval", 4, RelationKind::Input),
            pred("action_emergency_stop", 4, RelationKind::Input),
            pred("authority_restore", 3, RelationKind::Input),
            pred("rule_has_sod", 3, RelationKind::Input),
            pred("create_grant", 2, RelationKind::Input),
            pred("transition_grant", 6, RelationKind::Input),
            pred("transition_target", 4, RelationKind::Input),
            pred("uses_receipt", 1, RelationKind::Input),
            pred("transition_has_action", 3, RelationKind::Derived),
            pred("edge_without_sod", 4, RelationKind::Derived),
            pred("reaches_sensitive_without_sod", 3, RelationKind::Derived),
            pred("self_ratifiable", 6, RelationKind::Derived),
        ],
        rules: sod_reachability_rules(),
    }
}

fn sod_reachability_rules() -> Vec<Rule> {
    vec![
        Rule {
            id: "transition_has_action_rule".to_owned(),
            mode: Mode::Entailment,
            head: atom("transition_has_action", &["T", "L", "Tr"]),
            body: vec![Literal::Positive(atom(
                "transition_action",
                &["A", "T", "L", "Tr"],
            ))],
        },
        Rule {
            id: "edge_without_sod_by_action".to_owned(),
            mode: Mode::Entailment,
            head: atom("edge_without_sod", &["T", "L", "S1", "S2"]),
            body: vec![
                Literal::Positive(atom("transition_edge", &["T", "L", "Tr", "S1", "S2"])),
                Literal::Positive(atom("transition_action", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_independent", &["A"])),
                Literal::Negative(atom("action_has_sod", &["A", "T"])),
                Literal::Negative(atom("action_transition_sod", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_prior_approval", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("decision_basis", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_emergency_stop", &["A", "T", "L", "Tr"])),
            ],
        },
        Rule {
            id: "edge_without_sod_auto".to_owned(),
            mode: Mode::Entailment,
            head: atom("edge_without_sod", &["T", "L", "S1", "S2"]),
            body: vec![
                Literal::Positive(atom("transition_edge", &["T", "L", "Tr", "S1", "S2"])),
                Literal::Negative(atom("transition_has_action", &["T", "L", "Tr"])),
            ],
        },
        Rule {
            id: "reach_base".to_owned(),
            mode: Mode::Entailment,
            head: atom("reaches_sensitive_without_sod", &["T", "L", "S"]),
            body: vec![Literal::Positive(atom("sensitive_state", &["T", "L", "S"]))],
        },
        Rule {
            id: "reach_step".to_owned(),
            mode: Mode::Entailment,
            head: atom("reaches_sensitive_without_sod", &["T", "L", "S1"]),
            body: vec![
                Literal::Positive(atom("edge_without_sod", &["T", "L", "S1", "S2"])),
                Literal::Positive(atom("reaches_sensitive_without_sod", &["T", "L", "S2"])),
            ],
        },
        Rule {
            id: "self_ratifiable_rule".to_owned(),
            mode: Mode::Validation,
            head: atom("self_ratifiable", &["R", "A", "T", "Tr", "L", "S"]),
            body: vec![
                Literal::Positive(atom("protected_creator", &["T"])),
                Literal::Positive(atom("create_grant", &["R", "T"])),
                Literal::Positive(atom(
                    "transition_grant",
                    &["RuleKey", "R", "A", "T", "L", "Tr"],
                )),
                Literal::Positive(atom("transition_target", &["T", "L", "Tr", "S"])),
                Literal::Positive(atom("reaches_sensitive_without_sod", &["T", "L", "S"])),
                Literal::Negative(atom("action_independent", &["A"])),
                Literal::Negative(atom("action_transition_sod", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_prior_approval", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("decision_basis", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_emergency_stop", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("rule_has_sod", &["RuleKey", "A", "T"])),
                Literal::Negative(atom("uses_receipt", &["A"])),
            ],
        },
        Rule {
            id: "self_ratifiable_authority_restore".to_owned(),
            mode: Mode::Validation,
            head: atom("self_ratifiable", &["R", "A", "T", "Tr", "L", "S"]),
            body: vec![
                Literal::Positive(atom("protected_creator", &["T"])),
                Literal::Positive(atom("create_grant", &["R", "T"])),
                Literal::Positive(atom(
                    "transition_grant",
                    &["RuleKey", "R", "A", "T", "L", "Tr"],
                )),
                Literal::Positive(atom("authority_restore", &["T", "L", "Tr"])),
                Literal::Positive(atom("transition_target", &["T", "L", "Tr", "S"])),
                Literal::Negative(atom("action_independent", &["A"])),
                Literal::Negative(atom("action_transition_sod", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("action_prior_approval", &["A", "T", "L", "Tr"])),
                Literal::Negative(atom("rule_has_sod", &["RuleKey", "A", "T"])),
                Literal::Negative(atom("uses_receipt", &["A"])),
            ],
        },
    ]
}

fn ambiguous_actions(set: &ExtractedSet) -> BTreeSet<&str> {
    let mut ids = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for action in &set.actions {
        if !ids.insert(action.action_id.as_str()) {
            duplicates.insert(action.action_id.as_str());
        }
    }
    duplicates
}

pub(super) fn run_sod_reachability(
    set: &ExtractedSet,
    eval_errors: &mut Vec<String>,
    invalid_counts: &mut Vec<(String, String)>,
) -> Vec<SelfRatifiableFinding> {
    let program = sod_reachability_program();
    let collected = collect_sod_facts(set, invalid_counts);
    let eval = match evaluate(
        &program,
        &collected.facts,
        Budget::default(),
        ExecBudget::default(),
    ) {
        Ok(eval) => eval,
        Err(err) => {
            eval_errors.push(format!("sod_reachability: {err:?}"));
            return Vec::new();
        }
    };
    if eval.tuples("self_ratifiable").is_empty() {
        return Vec::new();
    }
    let paths = LifecyclePaths::new(set, &eval, &collected.emergency_stops);
    let actions_by_id: BTreeMap<&str, &ActionRoot> = set
        .actions
        .iter()
        .map(|a| (a.action_id.as_str(), a))
        .collect();
    let mut out = Vec::new();
    for row in eval.tuples("self_ratifiable") {
        let [r, a, t, tr, l, target] = row.as_slice() else {
            eval_errors.push("sod_reachability: invalid finding".to_owned());
            continue;
        };
        let (action_id, object_type, tr_id, lc_prop, target_state) =
            (as_str(a), as_str(t), as_str(tr), as_str(l), as_str(target));
        let start = (object_type, lc_prop, target_state);
        let (mut state_path, mut sensitivity) = trace_path(&paths.suffix, start);
        let is_restore = BTreeSet::contains(
            &collected.emergency_stops.authority_restorations,
            &(object_type.to_owned(), lc_prop.to_owned(), tr_id.to_owned()),
        );
        if is_restore && sensitivity == "unknown sensitivity" {
            sensitivity = "authority restoration";
            state_path = vec![target_state.to_owned()];
        }
        let unguarded_prefix = paths.approach(object_type, lc_prop, tr_id);
        let (classification, reason) = classify_finding(
            set,
            &collected,
            actions_by_id.get(action_id).copied(),
            (action_id, object_type, lc_prop, tr_id),
            sensitivity,
            unguarded_prefix.is_some(),
        );
        out.push(SelfRatifiableFinding {
            role: as_str(r).to_owned(),
            action_id: action_id.to_owned(),
            object_type: object_type.to_owned(),
            transition_id: tr_id.to_owned(),
            lifecycle: lc_prop.to_owned(),
            unguarded_prefix,
            state_path,
            sensitivity,
            classification,
            reason,
        });
    }
    out.sort();
    out.dedup_by(|a, b| {
        a.role == b.role
            && a.action_id == b.action_id
            && a.object_type == b.object_type
            && a.transition_id == b.transition_id
    });
    out
}

#[cfg(test)]
#[test]
fn shortest_sensitive_path_stays_in_its_lifecycle_and_terminates_on_cycles() {
    use classify::{Edges, Paths, expand_paths};
    crate::hegel(32, |tc| {
        let direct = tc.draw(norn_testkit::hegel::generators::booleans());
        let key = |state| ("object", "status", state);
        let seeds = Paths::from([(key("end"), (None, "immutable"))]);
        let mut edges = Edges::from([
            (key("end"), BTreeSet::from(["b"])),
            (key("b"), BTreeSet::from(["a"])),
            (key("a"), BTreeSet::from(["b"])),
            (("object", "other", "end"), BTreeSet::from(["a"])),
        ]);
        if direct {
            edges.entry(key("end")).or_default().insert("a");
        }
        let paths = expand_paths(seeds, &edges);
        let expected = if direct {
            vec!["a", "end"]
        } else {
            vec!["a", "b", "end"]
        };
        assert_eq!(trace_path(&paths, key("a")).0, expected);
        assert!(!paths.contains_key(&("object", "other", "a")));
    });
}
