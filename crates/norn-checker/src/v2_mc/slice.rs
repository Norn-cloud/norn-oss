use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::v2::claims::BindingMode;
use norn_ir::{ObjectTypeName, PropertyId};

use super::{Act, Domain, Law, SkipReason, covers, read_fields};

pub(super) struct Slice {
    pub(super) actions: BTreeSet<usize>,
    pub(super) law: Option<usize>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Dependency {
    Field(ObjectTypeName, PropertyId),
    Present(ObjectTypeName),
}

#[derive(Default)]
pub(super) struct Influence {
    law_reads: BTreeMap<ObjectTypeName, BTreeSet<Dependency>>,
    writers: BTreeMap<Dependency, Vec<usize>>,
    inputs: BTreeMap<usize, BTreeSet<Dependency>>,
}

impl Influence {
    pub(super) fn new(domain: &Domain) -> Self {
        let mut graph = Self::default();
        for law in &domain.laws {
            graph
                .law_reads
                .entry(law.object_type.clone())
                .or_default()
                .extend(
                    law.program.reads().iter().map(|path| {
                        Dependency::Field(law.object_type.clone(), path.property.clone())
                    }),
                );
        }
        for (index, act) in domain.acts.iter().enumerate() {
            let Some(exact) = &act.exact else { continue };
            let inputs = graph.inputs.entry(index).or_default();
            let types: BTreeMap<_, _> = act
                .bindings
                .iter()
                .map(|binding| (&binding.name, &binding.object_type))
                .keyed();
            for binding in &act.bindings {
                let key = Dependency::Present(binding.object_type.clone());
                if binding.mode != BindingMode::Produce
                    || graph.law_reads.contains_key(&binding.object_type)
                {
                    inputs.insert(key.clone());
                }
                if binding.mode != BindingMode::Pin {
                    graph.writers.entry(key).or_default().push(index);
                }
            }
            if let Some((alias, _)) = &exact.transition
                && let Some(ty) = types.get(alias)
                && let Some(lifecycle) = domain.kind_of(ty).and_then(|kind| kind.lifecycle.as_ref())
            {
                let field = Dependency::Field((*ty).clone(), lifecycle.property.clone());
                inputs.insert(field.clone());
                graph.writers.entry(field).or_default().push(index);
            }
            for (target, _) in &exact.writes {
                if let Some(ty) = types.get(&target.alias) {
                    graph
                        .writers
                        .entry(Dependency::Field((*ty).clone(), target.property.clone()))
                        .or_default()
                        .push(index);
                }
            }
            for program in exact
                .refusals
                .iter()
                .chain(exact.writes.iter().map(|(_, p)| p))
            {
                for path in program.reads() {
                    if let Some(ty) = types.get(&path.alias) {
                        inputs.insert(Dependency::Field((*ty).clone(), path.property.clone()));
                    }
                }
            }
        }
        graph
    }

    pub(super) fn slice(&self, domain: &Domain, index: usize, law: &Law) -> Slice {
        let mut pending = vec![Dependency::Present(law.object_type.clone())];
        let mut seen = BTreeSet::new();
        let mut actions = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Dependency::Present(ty) = &key
                && let Some(fields) = self.law_reads.get(ty)
            {
                pending.extend(fields.iter().cloned());
            }
            for &writer in self.writers.get(&key).into_iter().flatten() {
                if actions.insert(writer)
                    && let Some(inputs) = self.inputs.get(&writer)
                {
                    pending.extend(inputs.iter().cloned());
                }
            }
        }
        let selected = actions.iter().filter_map(|&i| domain.acts.get(i));
        let fields = read_fields(&domain.kinds, selected, &domain.laws);
        actions.retain(|&i| {
            domain
                .acts
                .get(i)
                .is_some_and(|act| covers(&domain.kinds, act, &fields))
        });
        Slice {
            actions,
            law: Some(index),
        }
    }
}

impl Domain {
    pub(super) fn lifecycle_slice(&mut self) -> Slice {
        let fields = read_fields(&self.kinds, &self.acts, &self.laws);
        let mut actions = BTreeSet::new();
        for (index, act) in self.acts.iter_mut().enumerate() {
            if covers(&self.kinds, act, &fields) {
                actions.insert(index);
            } else {
                act.exact = None;
                if act.skip.is_none() {
                    act.skip = Some(SkipReason::UnsupportedRuleShape);
                }
            }
        }
        Slice { actions, law: None }
    }
}

impl Slice {
    pub(super) fn acts<'a>(&'a self, domain: &'a Domain) -> impl Iterator<Item = &'a Act> {
        self.actions
            .iter()
            .filter_map(|&index| domain.acts.get(index))
    }
}
