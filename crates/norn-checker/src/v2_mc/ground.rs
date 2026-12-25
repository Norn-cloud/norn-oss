use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ClaimRef};
use norn_ir::{ObjectTypeName, PropertyId};
use norn_mc::{
    ActionModel, ClaimFrame, FieldSpec, FieldValue, LawSpec, McModel, ObjectTypeModel,
    PreparedModel, Property, Update, Write,
};

use super::lower::values;
use super::{
    Act, CONFIG, Domain, Exact, Grounded, MAX_INITIAL, MAX_STEPS, Slice, claim, has, read_fields,
    show,
};

impl Domain {
    pub(super) fn ground(&self, slice: &Slice) -> Result<Grounded, usize> {
        let exact: Vec<(usize, &Act, &Exact)> = self
            .acts
            .iter()
            .enumerate()
            .filter(|(index, _)| slice.actions.contains(index))
            .filter_map(|(index, act)| act.exact.as_ref().map(|exact| (index, act, exact)))
            .collect();
        let mut seeds: BTreeMap<ObjectTypeName, Vec<ClaimRef>> = BTreeMap::new();
        for (_, act, _) in &exact {
            for (object_type, count) in bound_counts(act) {
                let have = seeds.entry(object_type.clone()).or_default();
                while have.len() < count {
                    let id = format!("#{}", have.len().saturating_add(1));
                    have.push(claim(&object_type, id));
                }
            }
        }
        let mut grounded = Grounded {
            model: McModel::default(),
            steps: BTreeMap::new(),
            targets: BTreeMap::new(),
            complete: seeds.values().flatten().cloned().collect(),
            seeds: seeds.values().flatten().cloned().collect(),
        };
        let mut fresh: BTreeMap<ObjectTypeName, usize> = BTreeMap::new();
        let mut produced: BTreeMap<ObjectTypeName, Vec<ClaimRef>> = BTreeMap::new();
        for round in 0..2 {
            let mut pool = seeds.clone();
            for (object_type, objects) in &produced {
                pool.entry(object_type.clone())
                    .or_default()
                    .extend(objects.iter().cloned());
            }
            let earlier: BTreeSet<ClaimRef> = produced.values().flatten().cloned().collect();
            let mut made = Vec::new();
            for (index, act, exact) in &exact {
                for assignment in assignments(act, &pool).ok_or(grounded.model.actions.len())? {
                    let reuses = assignment.values().any(|object| has(&earlier, object));
                    if (round == 0) == reuses {
                        continue;
                    }
                    let actions = ground_act(act, exact, assignment, &mut fresh, &mut made);
                    for model in actions {
                        if grounded.model.actions.len() == MAX_STEPS {
                            return Err(MAX_STEPS);
                        }
                        grounded.steps.insert(model.name.clone(), *index);
                        grounded.model.actions.push(model);
                    }
                }
            }
            if round == 0 {
                grounded.complete.extend(made.iter().cloned());
                for object in made {
                    produced
                        .entry(object.object_type.clone())
                        .or_default()
                        .push(object);
                }
            }
        }
        self.types_and_laws(&mut grounded, slice.law);
        Ok(grounded)
    }

    fn types_and_laws(&self, grounded: &mut Grounded, target: Option<usize>) {
        let universe: BTreeSet<ClaimRef> = grounded
            .model
            .actions
            .iter()
            .flat_map(|action| action.bindings.values().cloned())
            .collect();
        let mut mentioned: BTreeMap<ObjectTypeName, BTreeSet<PropertyId>> = BTreeMap::new();
        for action in &grounded.model.actions {
            let programs = action
                .refusals
                .iter()
                .chain(
                    action
                        .writes
                        .iter()
                        .filter_map(|write| match &write.update {
                            Update::Core(program) => Some(program.as_ref()),
                            Update::Set(_) | Update::Add(_) => None,
                        }),
                );
            let paths = programs
                .flat_map(|program| program.reads().iter())
                .chain(action.writes.iter().map(|write| &write.target));
            for path in paths {
                if let Some(object) = action.bindings.get(&path.alias) {
                    mentioned
                        .entry(object.object_type.clone())
                        .or_default()
                        .insert(path.property.clone());
                }
            }
        }
        for law in &self.laws {
            mentioned
                .entry(law.object_type.clone())
                .or_default()
                .extend(law.program.reads().iter().map(|path| path.property.clone()));
        }
        for object in &universe {
            let Some(kind) = self.kind_of(&object.object_type) else {
                continue;
            };
            let names = mentioned.get(&object.object_type);
            let mut fields = BTreeMap::new();
            for (property, domain) in &kind.fields {
                let lifecycle = kind
                    .lifecycle
                    .as_ref()
                    .filter(|lifecycle| &lifecycle.property == property);
                if lifecycle.is_none() && !names.is_some_and(|names| has(names, property)) {
                    continue;
                }
                let initial = lifecycle
                    .and_then(|lifecycle| lifecycle.initial.first().cloned().map(FieldValue::Enum))
                    .or_else(|| values(domain).into_iter().next());
                if let Some(initial) = initial {
                    let domain = domain.clone();
                    fields.insert(property.clone(), FieldSpec { domain, initial });
                }
            }
            let model = ObjectTypeModel {
                consumption: kind.consumption,
                lifecycle: kind.lifecycle.clone(),
                fields,
            };
            grounded
                .model
                .types
                .insert(object.object_type.clone(), model);
        }
        for (index, law) in self.laws.iter().enumerate() {
            for object in universe
                .iter()
                .filter(|object| object.object_type == law.object_type)
            {
                let name = format!("{index}: {} on {}", law.id, show(object));
                if target == Some(index) {
                    grounded
                        .targets
                        .insert(name.clone(), (index, object.clone()));
                }
                grounded.model.laws.push(LawSpec::WhilePresent {
                    name,
                    aliases: BTreeMap::from([(law.alias.clone(), object.clone())]),
                    program: Box::new(law.program.clone()),
                });
            }
        }
    }

    pub(super) fn initial_states(
        &self,
        grounded: &Grounded,
        prepared: &PreparedModel<'_>,
    ) -> (Vec<Initial>, Option<(&'static str, usize)>) {
        let law_fields = read_fields(&self.kinds, std::iter::empty(), &self.laws);
        let mut constrained = Vec::new();
        let mut free = Vec::new();
        let mut base = Initial::new();
        let mut combinations = 1_usize;
        for seed in &grounded.seeds {
            let Some(ty) = grounded.model.types.get(&seed.object_type) else {
                continue;
            };
            let lifecycle = self
                .kind_of(&seed.object_type)
                .and_then(|kind| kind.lifecycle.as_ref());
            base.insert(seed.clone(), BTreeMap::new());
            for (property, spec) in &ty.fields {
                let options: Vec<FieldValue> = match lifecycle {
                    Some(lifecycle) if &lifecycle.property == property => lifecycle
                        .initial
                        .iter()
                        .cloned()
                        .map(FieldValue::Enum)
                        .collect(),
                    Some(_) | None => values(&spec.domain),
                };
                if law_fields.contains(&(seed.object_type.clone(), property.clone())) {
                    combinations = combinations.saturating_mul(options.len());
                    constrained.push((seed, property, options));
                } else {
                    free.push((seed, property, options));
                }
            }
        }
        let mut states = Vec::new();
        let mut limit = None;
        for mut ordinal in 0..combinations {
            if ordinal == CONFIG.max_states {
                limit = Some(("initialCandidates", CONFIG.max_states));
                break;
            }
            for (seed, property, options) in constrained.iter().rev() {
                let index = ordinal.checked_rem(options.len()).unwrap_or_default();
                ordinal = ordinal.checked_div(options.len()).unwrap_or_default();
                if let Some(value) = options.get(index) {
                    base.entry((*seed).clone())
                        .or_default()
                        .insert((*property).clone(), value.clone());
                }
            }
            if matches!(
                prepared.initial_violation(&base),
                Ok(Some(Property::Law { .. }))
            ) {
                continue;
            }
            if states.len() == MAX_INITIAL {
                limit = Some(("initialStates", MAX_INITIAL));
                break;
            }
            states.push(base.clone());
        }
        for (seed, property, options) in free {
            if states.len().saturating_mul(options.len()) > MAX_INITIAL {
                limit.get_or_insert(("initialStates", MAX_INITIAL));
            }
            states = product(&states, &options, |state, value| {
                state
                    .entry(seed.clone())
                    .or_default()
                    .insert(property.clone(), value);
            });
        }
        (states, limit)
    }
}

type Initial = BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>;

fn bound_counts(act: &Act) -> BTreeMap<ObjectTypeName, usize> {
    let mut counts = BTreeMap::new();
    for binding in &act.bindings {
        if binding.mode != BindingMode::Produce {
            let count: &mut usize = counts.entry(binding.object_type.clone()).or_default();
            *count = count.saturating_add(1);
        }
    }
    counts
}

fn assignments(
    act: &Act,
    pool: &BTreeMap<ObjectTypeName, Vec<ClaimRef>>,
) -> Option<Vec<BTreeMap<String, ClaimRef>>> {
    let mut out = vec![BTreeMap::new()];
    for binding in act
        .bindings
        .iter()
        .filter(|binding| binding.mode != BindingMode::Produce)
    {
        let candidates = pool
            .get(&binding.object_type)
            .map_or(&[][..], Vec::as_slice);
        out = out
            .into_iter()
            .flat_map(|partial: BTreeMap<String, ClaimRef>| {
                candidates
                    .iter()
                    .filter(|object| !partial.values().any(|taken| taken == *object))
                    .map(|object| {
                        let mut next = partial.clone();
                        next.insert(binding.name.clone(), object.clone());
                        next
                    })
                    .take(MAX_STEPS.saturating_add(1))
                    .collect::<Vec<_>>()
            })
            .take(MAX_STEPS.saturating_add(1))
            .collect();
        if out.len() > MAX_STEPS {
            return None;
        }
    }
    Some(out)
}

fn ground_act(
    act: &Act,
    exact: &Exact,
    mut bindings: BTreeMap<String, ClaimRef>,
    fresh: &mut BTreeMap<ObjectTypeName, usize>,
    made: &mut Vec<ClaimRef>,
) -> Vec<ActionModel> {
    let mut claims = ClaimFrame::default();
    for binding in &act.bindings {
        match binding.mode {
            BindingMode::Produce => {
                let next: &mut usize = fresh.entry(binding.object_type.clone()).or_default();
                *next = next.saturating_add(1);
                let object = claim(&binding.object_type, format!("+{next}"));
                made.push(object.clone());
                bindings.insert(binding.name.clone(), object);
                claims.produce.insert(binding.name.clone());
            }
            BindingMode::Consume => {
                claims.consume.insert(binding.name.clone());
            }
            BindingMode::Pin => {}
        }
    }
    let label: Vec<String> = bindings
        .iter()
        .map(|(slot, object)| format!("{slot}={}", object.object_id))
        .collect();
    let name = format!("{}({})", act.id, label.join(", "));
    let base = ActionModel {
        name: name.clone(),
        bindings,
        refusals: exact.refusals.clone(),
        writes: exact
            .writes
            .iter()
            .map(|(target, program)| Write {
                target: target.clone(),
                update: Update::Core(Box::new(program.clone())),
            })
            .collect(),
        claims,
        store_gated: true,
        ..ActionModel::default()
    };
    let Some((slot, ids)) = &exact.transition else {
        return vec![base];
    };
    ids.iter()
        .map(|id| ActionModel {
            name: if ids.len() > 1 {
                format!("{name} via {}", id.0)
            } else {
                name.clone()
            },
            transition: Some((slot.clone(), id.clone())),
            ..base.clone()
        })
        .collect()
}

fn product<L: Clone, R: Clone>(left: &[L], right: &[R], join: impl Fn(&mut L, R)) -> Vec<L> {
    left.iter()
        .flat_map(|item| {
            right.iter().map(|value| {
                let mut next = item.clone();
                join(&mut next, value.clone());
                next
            })
        })
        .take(MAX_INITIAL)
        .collect()
}
