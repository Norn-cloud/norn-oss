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

pub(super) use writers::Pool;

const MAX_ALIASES: usize = 4;
const MAX_STEPS: usize = 64;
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

struct Law {
    rule: RulePayloadV3,
    site: LawSite,
    fields: BTreeMap<PropertyId, CoreType>,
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
    Law { rule, site, fields }.induct(&writers, solver)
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
    fn induct(mut self, writers: &Writers, solver: &mut dyn Solver) -> Option<Verdict> {
        let steps = self.steps(writers)?;
        let mut fuel = TurnFuel::new(LAW_FUEL);
        let obligations = steps
            .into_iter()
            .map(|step| self.obligation(step, writers, &mut fuel))
            .collect::<Option<Vec<_>>>()?;
        let identity: Vec<(String, &[u8; 32])> = obligations
            .iter()
            .map(|obligation| (obligation.step.name(), obligation.core.digest()))
            .collect();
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
                        return Some(Verdict::Violated(Violation {
                            action: obligation.step.action.id.clone(),
                            assignment,
                        }));
                    }
                    complete = false;
                }
                CoreProofOutcome::Unknown(_) => complete = false,
            }
        }
        if !complete {
            return None;
        }
        self.site.expected_goals = expected;
        LawCertificate::seal(self.site, certificates)
            .map(|bundle| Verdict::Preserved(Box::new(bundle)))
    }

    fn steps<'a>(&self, writers: &'a Writers) -> Option<Vec<Step<'a>>> {
        let mut steps = Vec::new();
        for action in &writers.actions {
            for (created, names) in [(true, &action.created), (false, &action.updated)] {
                for group in subsets(names)? {
                    steps.extend(Step::new(action, created, group)?);
                }
            }
        }
        let governed = |lifecycle: &&Lifecycle| self.fields.contains_key(&lifecycle.property);
        let triggered = writers
            .lifecycles
            .iter()
            .chain(&writers.inherited)
            .filter(governed)
            .flat_map(|lifecycle| &lifecycle.transitions)
            .any(|transition| transition.trigger.is_some());
        let undefined = |step: &Step<'_>| {
            step.created
                && self.fields.iter().any(|(property, field)| {
                    !step.writes.contains_key(property)
                        && !writers.lifecycles.iter().any(|lifecycle| {
                            lifecycle.property == *property && starts(lifecycle, field)
                        })
                })
        };
        let escapes = |step: &Step<'_>| {
            step.writes.iter().any(|(property, rule)| {
                self.fields
                    .get(*property)
                    .is_some_and(|field| !fits(&rule.output, field))
            })
        };
        (!triggered
            && steps.len() <= MAX_STEPS
            && steps.iter().any(|step| step.created)
            && !steps.iter().any(undefined)
            && !steps.iter().any(escapes))
        .then_some(steps)
    }

    fn obligation<'a>(
        &self,
        step: Step<'a>,
        writers: &Writers,
        fuel: &mut TurnFuel,
    ) -> Option<Obligation<'a>> {
        let mut weave = Weave::default();
        let mut result = weave.rule(
            &self.rule,
            Some(&|path: &ReadPath| Some(step.after(&path.property))),
        )?;
        if !step.created {
            let before = weave.rule(
                &self.rule,
                Some(&|path: &ReadPath| Some(Slot::Before(path.property.clone()))),
            )?;
            result = weave.implies(before, result)?;
        }
        for premise in self.premises(&step, writers) {
            let mut trial = weave.clone();
            let Some(next) = self
                .assume(&premise, &step, &mut trial)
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
        Some(Obligation { step, core, slots })
    }

    fn premises<'s>(&'s self, step: &'s Step<'_>, writers: &'s Writers) -> Vec<Premise<'s>> {
        let mut premises: Vec<_> = step
            .writes
            .iter()
            .filter(|(property, _)| self.fields.contains_key(**property))
            .map(|(property, rule)| Premise::Written(property, rule))
            .collect();
        if !step.created && premises.is_empty() {
            return premises;
        }
        for lifecycle in &writers.lifecycles {
            if !self.fields.contains_key(&lifecycle.property) {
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

    fn assume(&self, premise: &Premise<'_>, step: &Step<'_>, weave: &mut Weave) -> Option<ValueId> {
        let read = |path: &ReadPath| step.read(path);
        match premise {
            Premise::Written(property, rule) => {
                let value = weave.rule(rule, Some(&read))?;
                let after = weave.slot(&step.after(property), self.fields.get(*property)?)?;
                weave.bin(BinOp::Eq, after, value)
            }
            Premise::Passed(guard) => {
                let refused = weave.rule(guard, Some(&read))?;
                weave.not(refused)
            }
            Premise::Starts(lifecycle) => {
                let after = weave.slot(
                    &step.after(&lifecycle.property),
                    self.fields.get(&lifecycle.property)?,
                )?;
                member(weave, after, lifecycle.initial.iter().map(String::as_str))
            }
            Premise::Moves(lifecycle, target) => {
                let before = weave.slot(
                    &Slot::Before(lifecycle.property.clone()),
                    self.fields.get(&lifecycle.property)?,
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
