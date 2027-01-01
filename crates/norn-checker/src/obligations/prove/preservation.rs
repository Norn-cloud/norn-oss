mod writers;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, AdmittedCore, TurnFuel, Value};
use norn_ir::v2::closure::UnknownPolicy;
use norn_ir::v2::core::{BinOp, Literal, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{Lifecycle, PropertyId};

use super::super::agreement::Solver;
use super::super::solver::core_program::{LAW_FUEL, lowers, prove_core_program_metered};
use super::super::solver::{CoreProofOutcome, GoalContext};
use super::law::Declaration;
use super::weave::{Slot, Slots, Weave, evaluate, text};
use crate::ifc::v2::admission::{ProgramFacts, within};
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite};
use crate::v2_ext::env;
use writers::{Action, Writers};

pub(crate) use writers::Pool;

const MAX_ALIASES: usize = 4;
const MAX_STEPS: usize = 64;
const MAX_HOUDINI_ROUNDS: usize = 8;
const MAX_HOUDINI_CANDIDATES: usize = 8;
const STEP_BUDGET: u64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub action: String,
    pub assignment: BTreeMap<String, String>,
}

pub(super) enum Verdict {
    Preserved(Box<LawCertificate>),
    Violated(Violation),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ActionPreservation {
    Preserved,
    Violated(Violation),
    NoStep,
    Unknown,
}

struct Law {
    rule: RulePayloadV3,
    site: LawSite,
    fields: BTreeMap<PropertyId, CoreType>,
    siblings: Vec<RulePayloadV3>,
}

struct HoudiniRound<'a> {
    context: &'a GoalContext,
    budget: &'a CertBudget,
    solver: &'a mut dyn Solver,
    fuel: &'a mut TurnFuel,
    all_certs: &'a mut Vec<crate::residual_slicer::VerifiedCertificate>,
    all_expected: &'a mut BTreeSet<[u8; 32]>,
}

struct TimerStep<'a> {
    property: &'a PropertyId,
    transition_id: &'a str,
    from: &'a [String],
    to: &'a str,
}

impl TimerStep<'_> {
    fn name(&self) -> String {
        format!("timer/{}/{}", self.property.0, self.transition_id)
    }

    fn after(&self, property: &PropertyId) -> Slot {
        if property == self.property {
            Slot::After(property.clone())
        } else {
            Slot::Before(property.clone())
        }
    }
}

struct Step<'a> {
    action: &'a Action,
    created: bool,
    group: BTreeSet<&'a str>,
    writes: BTreeMap<&'a PropertyId, &'a RulePayloadV3>,
}

struct Obligation<'a> {
    step: Step<'a>,
    core: AdmittedCore,
    slots: Slots,
}

enum Premise<'a> {
    Written(&'a PropertyId, &'a RulePayloadV3),
    Starts(&'a Lifecycle),
    Moves(&'a Lifecycle, &'a str),
    Passed(&'a RulePayloadV3),
}

pub(super) fn certify(
    declaration: &Declaration,
    (artifact, id): (&str, &str),
    pool: &Pool<'_>,
    solver: &mut dyn Solver,
) -> Option<Verdict> {
    let (rule, site) = declaration.attached(id)?;
    let [entry] = rule.slice.as_slice() else {
        return None;
    };
    if !rule.params.is_empty() || rule.on_unknown.effective() != UnknownPolicy::Refuse {
        return None;
    }
    if !pool.declares(artifact, entry.object_type.as_str()) {
        return None;
    }
    let fields = ProgramFacts::admit_rule(&rule, &env(&rule.slice))
        .ok()?
        .admitted()
        .read_types()
        .iter()
        .map(|(path, ty)| (path.property.clone(), ty.clone()))
        .collect();
    let writers = Writers::collect(pool, entry.object_type.as_str())?;
    let siblings = pool
        .sibling_laws(artifact, entry.object_type.as_str(), id)
        .into_iter()
        .take(MAX_HOUDINI_CANDIDATES)
        .collect();
    Law {
        rule,
        site,
        fields,
        siblings,
    }
    .induct(&writers, solver)
}

pub(crate) fn certify_rule_for_action(
    rule: RulePayloadV3,
    site: LawSite,
    owner_artifact: Option<&str>,
    target_action_id: &str,
    pool: &Pool<'_>,
    solver: &mut dyn Solver,
) -> ActionPreservation {
    let [entry] = rule.slice.as_slice() else {
        return ActionPreservation::Unknown;
    };
    if !rule.params.is_empty() || rule.on_unknown.effective() != UnknownPolicy::Refuse {
        return ActionPreservation::Unknown;
    }
    if let Some(artifact) = owner_artifact
        && !pool.declares(artifact, entry.object_type.as_str())
    {
        return ActionPreservation::Unknown;
    }
    let Ok(admitted) = ProgramFacts::admit_rule(&rule, &env(&rule.slice)) else {
        return ActionPreservation::Unknown;
    };
    let fields = admitted
        .admitted()
        .read_types()
        .iter()
        .map(|(path, ty)| (path.property.clone(), ty.clone()))
        .collect();
    let Some(writers) = Writers::collect(pool, entry.object_type.as_str()) else {
        return ActionPreservation::Unknown;
    };
    Law {
        rule,
        site,
        fields,
        siblings: Vec::new(),
    }
    .induct_action(&writers, target_action_id, solver)
}

fn subsets(names: &[String]) -> Option<Vec<BTreeSet<&str>>> {
    if names.len() > MAX_ALIASES {
        return None;
    }
    let mut sets = vec![BTreeSet::new()];
    for name in names {
        let mut wider = sets.clone();
        for set in &mut wider {
            set.insert(name.as_str());
        }
        sets.append(&mut wider);
    }
    sets.retain(|set| !set.is_empty());
    sets.sort_by_key(BTreeSet::len);
    Some(sets)
}

fn fits(output: &CoreType, field: &CoreType) -> bool {
    Abs::of(output).is_ok_and(|output| Abs::of(field).is_ok_and(|field| within(&output, &field)))
}

fn starts(lifecycle: &Lifecycle, field: &CoreType) -> bool {
    let CoreType::Enum { values } = field else {
        return false;
    };
    lifecycle.initial.len() == 1 && lifecycle.initial.iter().all(|label| values.contains(label))
}

fn constant(rule: &RulePayloadV3) -> Option<&str> {
    let body = &rule.program.body;
    let binding = body.lets.iter().find(|binding| binding.id == body.result)?;
    if let Op::Const {
        value: Literal::Enum(label),
    } = &binding.op
    {
        Some(label)
    } else {
        None
    }
}

impl<'a> Step<'a> {
    fn new(action: &'a Action, created: bool, group: BTreeSet<&'a str>) -> Option<Vec<Self>> {
        let mut writes = BTreeMap::new();
        let mut authors = BTreeMap::new();
        for write in &action.writes {
            let Some(&alias) = group.get(write.alias.as_str()) else {
                continue;
            };
            writes.insert(&write.property, &write.rule);
            if let Some(author) = authors.insert(&write.property, alias) {
                return (author != alias).then(Vec::new);
            }
        }
        Some(vec![Self {
            action,
            created,
            group,
            writes,
        }])
    }

    fn name(&self) -> String {
        let mut name = self.action.id.clone();
        for alias in &self.group {
            name.push('/');
            name.push_str(alias);
        }
        name
    }

    fn read(&self, path: &ReadPath) -> Option<Slot> {
        if self.action.produced.contains(&path.alias) {
            return None;
        }
        Some(
            if path.hops.is_empty() && self.group.contains(path.alias.as_str()) {
                Slot::Before(path.property.clone())
            } else {
                Slot::Row(path.clone())
            },
        )
    }

    fn after(&self, property: &PropertyId) -> Slot {
        if self.created || self.writes.contains_key(property) {
            Slot::After(property.clone())
        } else {
            Slot::Before(property.clone())
        }
    }
}

impl Law {
    fn timer_steps<'a>(
        fields: &BTreeMap<PropertyId, CoreType>,
        writers: &'a Writers,
    ) -> Option<Vec<TimerStep<'a>>> {
        let governed = |lifecycle: &&Lifecycle| fields.contains_key(&lifecycle.property);
        let inherited_triggered = writers
            .inherited
            .iter()
            .filter(governed)
            .flat_map(|lifecycle| &lifecycle.transitions)
            .any(|transition| transition.trigger.is_some());
        if inherited_triggered {
            return None;
        }
        let mut timers = Vec::new();
        for lifecycle in writers.lifecycles.iter().filter(governed) {
            let Some(CoreType::Enum { values }) = fields.get(&lifecycle.property) else {
                if lifecycle
                    .transitions
                    .iter()
                    .any(|transition| transition.trigger.is_some())
                {
                    return None;
                }
                continue;
            };
            for transition in &lifecycle.transitions {
                if transition.trigger.is_some() {
                    if !values.iter().any(|value| value == &transition.to) {
                        return None;
                    }
                    timers.push(TimerStep {
                        property: &lifecycle.property,
                        transition_id: transition.id.0.as_str(),
                        from: &transition.from,
                        to: transition.to.as_str(),
                    });
                }
            }
        }
        Some(timers)
    }

    fn timer_obligation(
        target: &RulePayloadV3,
        assumptions: &[&RulePayloadV3],
        fields: &BTreeMap<PropertyId, CoreType>,
        timer: &TimerStep<'_>,
    ) -> Option<AdmittedCore> {
        let mut weave = Weave::default();
        let mut result = weave.rule(
            target,
            Some(&|path: &ReadPath| Some(timer.after(&path.property))),
        )?;
        for rule in assumptions {
            let before = weave.rule(
                rule,
                Some(&|path: &ReadPath| Some(Slot::Before(path.property.clone()))),
            )?;
            result = weave.implies(before, result)?;
        }
        let ty = fields.get(timer.property)?;
        let before_state = weave.slot(&Slot::Before(timer.property.clone()), ty)?;
        if let Some(in_from) = member(
            &mut weave,
            before_state,
            timer.from.iter().map(String::as_str),
        ) {
            result = weave.implies(in_from, result)?;
        }
        let after_state = weave.slot(&Slot::After(timer.property.clone()), ty)?;
        let to_label = weave.label(timer.to)?;
        let eq_to = weave.bin(BinOp::Eq, after_state, to_label)?;
        result = weave.implies(eq_to, result)?;
        let (core, _) = weave.admit(result, STEP_BUDGET)?;
        Some(core)
    }

    fn induct(mut self, writers: &Writers, solver: &mut dyn Solver) -> Option<Verdict> {
        let steps = Self::steps_for(&self.fields, writers)?;
        let timers = Self::timer_steps(&self.fields, writers)?;
        let mut fuel = TurnFuel::new(LAW_FUEL);
        let obligations = steps
            .iter()
            .map(|step| {
                Self::obligation_with_fields(
                    &self.rule,
                    &[&self.rule],
                    &self.fields,
                    step,
                    writers,
                    &mut fuel,
                )
            })
            .collect::<Option<Vec<_>>>()?;
        let timer_cores = timers
            .iter()
            .map(|timer| Self::timer_obligation(&self.rule, &[&self.rule], &self.fields, timer))
            .collect::<Option<Vec<_>>>()?;
        let mut identity: Vec<(String, &[u8; 32])> = obligations
            .iter()
            .map(|obligation| (obligation.step.name(), obligation.core.digest()))
            .collect();
        for (timer, core) in timers.iter().zip(&timer_cores) {
            identity.push((timer.name(), core.digest()));
        }
        self.site.writer_set_digest = norn_canonical::digest_of(
            norn_canonical::HashProfile::Norn1,
            &("per-action-writers", identity),
        )
        .ok()?;
        let context = GoalContext::for_site(
            &self.site,
            self.site.semantics_version,
            self.site.arithmetic_scale,
        );
        let budget = CertBudget::default();
        let mut expected = BTreeSet::new();
        let mut certificates = Vec::new();
        let mut complete = true;
        let mut first_violation: Option<Violation> = None;
        for obligation in &obligations {
            match prove_core_program_metered(
                &obligation.core,
                (&context, &budget),
                Some(&mut *solver),
                &mut expected,
                &mut fuel,
            ) {
                CoreProofOutcome::Proved {
                    certificates: found,
                } => certificates.extend(found),
                CoreProofOutcome::Refuted { model } => {
                    if let Some(assignment) = self.replay(obligation, writers, &model) {
                        let violation = Violation {
                            action: obligation.step.action.id.clone(),
                            assignment,
                        };
                        if obligation.step.created || self.siblings.is_empty() {
                            return Some(Verdict::Violated(violation));
                        }
                        if first_violation.is_none() {
                            first_violation = Some(violation);
                        }
                    }
                    complete = false;
                }
                CoreProofOutcome::Unknown(_) => complete = false,
            }
        }
        for core in &timer_cores {
            match prove_core_program_metered(
                core,
                (&context, &budget),
                Some(&mut *solver),
                &mut expected,
                &mut fuel,
            ) {
                CoreProofOutcome::Proved {
                    certificates: found,
                } => certificates.extend(found),
                CoreProofOutcome::Refuted { .. } | CoreProofOutcome::Unknown(_) => {
                    complete = false;
                }
            }
        }
        if complete {
            self.site.expected_goals = expected;
            return LawCertificate::seal(self.site, certificates)
                .map(|bundle| Verdict::Preserved(Box::new(bundle)));
        }
        self.induct_houdini(writers, solver)
            .or_else(|| first_violation.map(Verdict::Violated))
    }

    fn build_houdini_obligations(
        cand_rule: &RulePayloadV3,
        active_rules: &[&RulePayloadV3],
        combined_fields: &BTreeMap<PropertyId, CoreType>,
        steps: &[Step<'_>],
        timers: &[TimerStep<'_>],
        writers: &Writers,
        fuel: &mut TurnFuel,
    ) -> Option<Vec<(String, AdmittedCore)>> {
        let mut built = Vec::with_capacity(steps.len().saturating_add(timers.len()));
        for step in steps {
            let ob = Self::obligation_with_fields(
                cand_rule,
                active_rules,
                combined_fields,
                step,
                writers,
                fuel,
            )?;
            built.push((
                format!("{}::{}", cand_rule.rule_id, ob.step.name()),
                ob.core,
            ));
        }
        for timer in timers {
            let core = Self::timer_obligation(cand_rule, active_rules, combined_fields, timer)?;
            built.push((format!("{}::{}", cand_rule.rule_id, timer.name()), core));
        }
        Some(built)
    }

    fn prove_houdini_candidate(
        obligations: &[(String, AdmittedCore)],
        round: &mut HoudiniRound<'_>,
    ) -> bool {
        for (_, core) in obligations {
            match prove_core_program_metered(
                core,
                (round.context, round.budget),
                Some(&mut *round.solver),
                round.all_expected,
                round.fuel,
            ) {
                CoreProofOutcome::Proved { certificates } => round.all_certs.extend(certificates),
                CoreProofOutcome::Refuted { .. } | CoreProofOutcome::Unknown(_) => return false,
            }
        }
        true
    }

    fn houdini_candidates(&self) -> Vec<(RulePayloadV3, BTreeMap<PropertyId, CoreType>)> {
        let mut candidates = vec![(self.rule.clone(), self.fields.clone())];
        for sibling in &self.siblings {
            let Ok(facts) = ProgramFacts::admit_rule(sibling, &env(&sibling.slice)) else {
                continue;
            };
            let sib_fields: BTreeMap<PropertyId, CoreType> = facts
                .admitted()
                .read_types()
                .iter()
                .map(|(path, ty)| (path.property.clone(), ty.clone()))
                .collect();
            candidates.push((sibling.clone(), sib_fields));
        }
        candidates
    }

    fn induct_houdini(mut self, writers: &Writers, solver: &mut dyn Solver) -> Option<Verdict> {
        if self.siblings.is_empty() {
            return None;
        }
        let candidates = self.houdini_candidates();
        if candidates.len() <= 1 {
            return None;
        }
        let mut active: Vec<usize> = (0..candidates.len()).collect();
        let budget = CertBudget::default();
        for _round in 0..MAX_HOUDINI_ROUNDS {
            let mut combined_fields = BTreeMap::new();
            for &idx in &active {
                if let Some((_, fields)) = candidates.get(idx) {
                    for (k, v) in fields {
                        combined_fields
                            .entry(k.clone())
                            .or_insert_with(|| v.clone());
                    }
                }
            }
            let steps = Self::steps_for(&combined_fields, writers)?;
            let timers = Self::timer_steps(&combined_fields, writers)?;
            let active_rules: Vec<&RulePayloadV3> = active
                .iter()
                .filter_map(|&idx| candidates.get(idx).map(|(r, _)| r))
                .collect();
            let mut fuel = TurnFuel::new(LAW_FUEL);
            let mut built_all: Vec<(usize, Vec<(String, AdmittedCore)>)> =
                Vec::with_capacity(active.len());
            let mut pruned = Vec::with_capacity(active.len());
            for &cand_idx in &active {
                let Some((cand_rule, _)) = candidates.get(cand_idx) else {
                    continue;
                };
                if let Some(built) = Self::build_houdini_obligations(
                    cand_rule,
                    &active_rules,
                    &combined_fields,
                    &steps,
                    &timers,
                    writers,
                    &mut fuel,
                ) {
                    pruned.push(cand_idx);
                    built_all.push((cand_idx, built));
                } else if cand_idx == 0 {
                    return None;
                }
            }
            if pruned.len() < active.len() {
                active = pruned;
                continue;
            }
            let id_refs: Vec<(String, &[u8; 32])> = built_all
                .iter()
                .flat_map(|(_, obs)| obs.iter().map(|(name, core)| (name.clone(), core.digest())))
                .collect();
            self.site.writer_set_digest = norn_canonical::digest_of(
                norn_canonical::HashProfile::Norn1,
                &("per-action-writers-houdini", id_refs),
            )
            .ok()?;
            let context = GoalContext::for_site(
                &self.site,
                self.site.semantics_version,
                self.site.arithmetic_scale,
            );
            let mut next_active = Vec::with_capacity(active.len());
            let mut all_certs = Vec::new();
            let mut all_expected = BTreeSet::new();
            let mut round_state = HoudiniRound {
                context: &context,
                budget: &budget,
                solver,
                fuel: &mut fuel,
                all_certs: &mut all_certs,
                all_expected: &mut all_expected,
            };
            for (cand_idx, obs) in &built_all {
                if Self::prove_houdini_candidate(obs, &mut round_state) {
                    next_active.push(*cand_idx);
                } else if *cand_idx == 0 {
                    return None;
                }
            }
            if next_active.len() == active.len() {
                self.site.expected_goals = all_expected;
                return LawCertificate::seal(self.site, all_certs)
                    .map(|bundle| Verdict::Preserved(Box::new(bundle)));
            }
            active = next_active;
        }
        None
    }

    fn induct_action(
        mut self,
        writers: &Writers,
        target_action_id: &str,
        solver: &mut dyn Solver,
    ) -> ActionPreservation {
        let Some(all_steps) = Self::steps_for(&self.fields, writers) else {
            return ActionPreservation::Unknown;
        };
        let steps: Vec<_> = all_steps
            .into_iter()
            .filter(|step| step.action.id == target_action_id)
            .collect();
        if steps.is_empty() {
            return ActionPreservation::NoStep;
        }
        let mut fuel = TurnFuel::new(LAW_FUEL);
        let Some(obligations) = steps
            .iter()
            .map(|step| {
                Self::obligation_with_fields(
                    &self.rule,
                    &[&self.rule],
                    &self.fields,
                    step,
                    writers,
                    &mut fuel,
                )
            })
            .collect::<Option<Vec<_>>>()
        else {
            return ActionPreservation::Unknown;
        };
        let identity: Vec<(String, &[u8; 32])> = obligations
            .iter()
            .map(|obligation| (obligation.step.name(), obligation.core.digest()))
            .collect();
        let Ok(digest) = norn_canonical::digest_of(
            norn_canonical::HashProfile::Norn1,
            &("per-action-writers", identity),
        ) else {
            return ActionPreservation::Unknown;
        };
        self.site.writer_set_digest = digest;
        let context = GoalContext::for_site(
            &self.site,
            self.site.semantics_version,
            self.site.arithmetic_scale,
        );
        let budget = CertBudget::default();
        let mut expected = BTreeSet::new();
        let mut complete = true;
        for obligation in &obligations {
            match prove_core_program_metered(
                &obligation.core,
                (&context, &budget),
                Some(&mut *solver),
                &mut expected,
                &mut fuel,
            ) {
                CoreProofOutcome::Proved { .. } => {}
                CoreProofOutcome::Refuted { model } => {
                    if let Some(assignment) = self.replay(obligation, writers, &model) {
                        return ActionPreservation::Violated(Violation {
                            action: obligation.step.action.id.clone(),
                            assignment,
                        });
                    }
                    complete = false;
                }
                CoreProofOutcome::Unknown(_) => complete = false,
            }
        }
        if complete {
            ActionPreservation::Preserved
        } else {
            ActionPreservation::Unknown
        }
    }

    fn steps_for<'a>(
        fields: &BTreeMap<PropertyId, CoreType>,
        writers: &'a Writers,
    ) -> Option<Vec<Step<'a>>> {
        let mut steps = Vec::new();
        for action in &writers.actions {
            for (created, names) in [(true, &action.created), (false, &action.updated)] {
                for group in subsets(names)? {
                    steps.extend(Step::new(action, created, group)?);
                }
            }
        }
        let undefined = |step: &Step<'_>| {
            step.created
                && fields.iter().any(|(property, field)| {
                    !step.writes.contains_key(property)
                        && !writers.lifecycles.iter().any(|lifecycle| {
                            lifecycle.property == *property && starts(lifecycle, field)
                        })
                })
        };
        let escapes = |step: &Step<'_>| {
            step.writes.iter().any(|(property, rule)| {
                fields
                    .get(*property)
                    .is_some_and(|field| !fits(&rule.output, field))
            })
        };
        (steps.len() <= MAX_STEPS
            && steps.iter().any(|step| step.created)
            && !steps.iter().any(undefined)
            && !steps.iter().any(escapes))
        .then_some(steps)
    }

    fn obligation_with_fields<'a>(
        target: &RulePayloadV3,
        assumptions: &[&RulePayloadV3],
        fields: &BTreeMap<PropertyId, CoreType>,
        step: &Step<'a>,
        writers: &Writers,
        fuel: &mut TurnFuel,
    ) -> Option<Obligation<'a>> {
        let mut weave = Weave::default();
        let mut result = weave.rule(
            target,
            Some(&|path: &ReadPath| Some(step.after(&path.property))),
        )?;
        if !step.created {
            for rule in assumptions {
                let before = weave.rule(
                    rule,
                    Some(&|path: &ReadPath| Some(Slot::Before(path.property.clone()))),
                )?;
                result = weave.implies(before, result)?;
            }
        }
        for premise in Self::premises_for(fields, step, writers) {
            let mut trial = weave.clone();
            let Some(next) = Self::assume_with(fields, &premise, step, &mut trial)
                .and_then(|assumed| trial.implies(assumed, result))
            else {
                continue;
            };
            if trial
                .clone()
                .admit(next, STEP_BUDGET)
                .is_some_and(|(core, _)| lowers(&core, fuel))
            {
                weave = trial;
                result = next;
            }
        }
        let (core, slots) = weave.admit(result, STEP_BUDGET)?;
        Some(Obligation {
            step: Step {
                action: step.action,
                created: step.created,
                group: step.group.clone(),
                writes: step.writes.clone(),
            },
            core,
            slots,
        })
    }

    fn premises_for<'s>(
        fields: &BTreeMap<PropertyId, CoreType>,
        step: &'s Step<'_>,
        writers: &'s Writers,
    ) -> Vec<Premise<'s>> {
        let mut premises: Vec<_> = step
            .writes
            .iter()
            .filter(|(property, _)| fields.contains_key(**property))
            .map(|(property, rule)| Premise::Written(property, rule))
            .collect();
        if !step.created && premises.is_empty() {
            return premises;
        }
        for lifecycle in &writers.lifecycles {
            if !fields.contains_key(&lifecycle.property) {
                continue;
            }
            if step.created {
                premises.push(Premise::Starts(lifecycle));
            } else if let Some(target) = step
                .writes
                .get(&lifecycle.property)
                .and_then(|rule| constant(rule))
            {
                premises.push(Premise::Moves(lifecycle, target));
            }
        }
        premises.extend(
            step.action
                .guards
                .iter()
                .flatten()
                .filter(|guard| guard.on_unknown.effective() == UnknownPolicy::Refuse)
                .map(Premise::Passed),
        );
        premises
    }

    fn assume_with(
        fields: &BTreeMap<PropertyId, CoreType>,
        premise: &Premise<'_>,
        step: &Step<'_>,
        weave: &mut Weave,
    ) -> Option<ValueId> {
        let read = |path: &ReadPath| step.read(path);
        match premise {
            Premise::Written(property, rule) => {
                let value = weave.rule(rule, Some(&read))?;
                let after = weave.slot(&step.after(property), fields.get(*property)?)?;
                weave.bin(BinOp::Eq, after, value)
            }
            Premise::Passed(guard) => {
                let refused = weave.rule(guard, Some(&read))?;
                weave.not(refused)
            }
            Premise::Starts(lifecycle) => {
                let after = weave.slot(
                    &step.after(&lifecycle.property),
                    fields.get(&lifecycle.property)?,
                )?;
                member(weave, after, lifecycle.initial.iter().map(String::as_str))
            }
            Premise::Moves(lifecycle, target) => {
                let before = weave.slot(
                    &Slot::Before(lifecycle.property.clone()),
                    fields.get(&lifecycle.property)?,
                )?;
                let sources: BTreeSet<&str> = lifecycle
                    .transitions
                    .iter()
                    .filter(|transition| transition.to == **target)
                    .flat_map(|transition| transition.from.iter().map(String::as_str))
                    .chain([*target])
                    .collect();
                member(weave, before, sources)
            }
        }
    }

    fn replay(
        &self,
        obligation: &Obligation<'_>,
        writers: &Writers,
        model: &[Value],
    ) -> Option<BTreeMap<String, String>> {
        let Obligation { step, core, slots } = obligation;
        let value = |slot: &Slot| {
            let index = usize::try_from(slots.get(slot)?.raw()).ok()?;
            model.get(index)
        };
        let holds = |rule: &RulePayloadV3, resolve: super::weave::Resolve<'_>| {
            if let Value::Bool(flag) = evaluate(rule, resolve, slots, model)? {
                Some(flag)
            } else {
                None
            }
        };
        let stateful = |slot: &Slot| {
            writers
                .lifecycles
                .iter()
                .any(|lifecycle| *slot == Slot::Before(lifecycle.property.clone()))
        };
        let read = |path: &ReadPath| {
            step.read(path)
                .filter(|slot| slots.contains_key(slot) || !stateful(slot))
        };
        let before = |path: &ReadPath| Some(Slot::Before(path.property.clone()));
        let after = |path: &ReadPath| Some(step.after(&path.property));
        if (!step.created && !holds(&self.rule, &before)?) || holds(&self.rule, &after)? {
            return None;
        }
        for guard in &step.action.guards {
            if holds(guard.as_ref()?, &read)? {
                return None;
            }
        }
        let mut moved = BTreeMap::new();
        for write in &step.action.writes {
            let result = evaluate(&write.rule, &read, slots, model)?;
            let stored = Abs::rule_output(&write.rule.output, result)?;
            let governed = step.group.contains(write.alias.as_str())
                && self.fields.contains_key(&write.property);
            if governed {
                let claimed = value(&Slot::After(write.property.clone()))?;
                if claimed.compare(&stored) != Some(Ordering::Equal) {
                    return None;
                }
            } else if write.moves_lifecycle {
                if !step.group.contains(write.alias.as_str()) {
                    return None;
                }
                moved.insert(&write.property, text(&stored)?);
            }
        }
        for lifecycle in &writers.lifecycles {
            let property = &lifecycle.property;
            let to = if self.fields.contains_key(property) {
                Some(text(value(&step.after(property))?)?)
            } else {
                moved.remove(property)
            };
            let from = value(&Slot::Before(property.clone())).and_then(text);
            let legal = match (to, from) {
                (Some(to), _) if step.created => lifecycle.initial.contains(&to),
                (None, _) => !step.created || lifecycle.initial.len() <= 1,
                (Some(to), Some(from)) => {
                    from == to || moves(lifecycle, &step.action.id, &from, &to)
                }
                (Some(_), None) => true,
            };
            if !legal {
                return None;
            }
        }
        core.program()
            .params
            .iter()
            .zip(model)
            .map(|(param, value)| Some((param.name.clone(), text(value)?)))
            .collect()
    }
}

fn moves(lifecycle: &Lifecycle, action: &str, from: &String, to: &str) -> bool {
    let local = action.rsplit('.').next().unwrap_or_default();
    let ids: Vec<&str> = lifecycle
        .transitions
        .iter()
        .filter(|transition| transition.to == to && transition.from.contains(from))
        .map(|transition| transition.id.0.as_str())
        .collect();
    ids.len() == 1 || ids.contains(&local)
}

fn member<'l>(
    weave: &mut Weave,
    value: ValueId,
    labels: impl IntoIterator<Item = &'l str>,
) -> Option<ValueId> {
    let mut any = None;
    for label in labels {
        let label = weave.label(label)?;
        let equal = weave.bin(BinOp::Eq, value, label)?;
        any = Some(match any {
            None => equal,
            Some(earlier) => weave.bin(BinOp::Or, earlier, equal)?,
        });
    }
    any
}
