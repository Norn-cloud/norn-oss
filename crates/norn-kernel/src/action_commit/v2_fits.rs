use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_checker::entity_instance::{EffectiveObjectType, WrittenValue};
use norn_ir::ObjectTypeName;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::ty::CoreType;

use crate::decision_commit::TypeCatalog;

use super::{Rule, V2Policy};

pub(super) struct Fits<'a> {
    pub(super) types: &'a TypeCatalog<'a>,
    pub(super) policy: &'a V2Policy,
    pub(super) starts: &'a BTreeMap<&'a str, &'a ObjectTypeName>,
}

struct Reach<'a> {
    ends: Vec<&'a EffectiveObjectType>,
    is_required: bool,
}

impl<'a> Fits<'a> {
    fn reach(&self, path: &ReadPath) -> Option<Reach<'a>> {
        let start = *self.starts.get(path.alias.as_str())?;
        let mut ends = self.types.types_within(start)?;
        let mut is_required = true;
        for hop in &path.hops {
            let mut targets = BTreeSet::new();
            for held in &ends {
                let links = self.types.effective_links(&held.name)?;
                let link = links.iter().find(|link| link.id == *hop)?;
                is_required &= link.cardinality.required;
                targets.insert(&link.target);
            }
            let next = targets
                .into_iter()
                .map(|name| self.types.types_within(name));
            ends = next.collect::<Option<Vec<_>>>()?.concat();
        }
        Some(Reach { ends, is_required })
    }

    fn form(&self, held: &EffectiveObjectType, property: &str) -> Option<&'a CoreType> {
        held.owners().find_map(|owner| {
            self.policy
                .field_type(&ObjectTypeName(owner.to_owned()), property)
        })
    }

    fn fields(&self, path: &ReadPath) -> Option<Vec<&'a EffectiveProperty>> {
        let ends = self.reach(path)?.ends.into_iter();
        ends.map(|held| held.property(path.property.as_str()))
            .collect()
    }

    fn always_fits(&self, path: &ReadPath, read: &CoreType) -> bool {
        let property = path.property.as_str();
        let can_be_empty = matches!(read, CoreType::Option { .. });
        self.reach(path).is_some_and(|reach| {
            (can_be_empty || reach.is_required)
                && reach.ends.into_iter().all(|held| {
                    held.property(property)
                        .is_some_and(|field| field.always_fits(self.form(held, property), read))
                })
        })
    }

    pub(super) fn can_refuse(
        &self,
        object_type: &ObjectTypeName,
        property: &str,
        rule: &Rule,
    ) -> bool {
        let program = rule.facts.admitted().program();
        let written = WrittenValue::of((&rule.output, program), |path| self.fields(path));
        self.types.types_within(object_type).is_none_or(|types| {
            types.into_iter().any(|held| {
                let form = self.form(held, property);
                held.can_refuse(property, form, &written, &self.policy.judged)
            })
        })
    }

    pub(super) fn misread<'r>(&self, rule: &'r Rule) -> impl Iterator<Item = &'r ReadPath> {
        let typed = rule.reads.iter();
        let typed = typed.filter_map(|(path, read)| Some((path, read.as_ref()?)));
        typed
            .filter(move |(path, read)| !self.always_fits(path, read))
            .map(|(path, _)| path)
    }
}
