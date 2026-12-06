//! Static element types for reverse link collections.
use super::{
    BTreeMap, BTreeSet, DeclaredLink, Derivation, EnvError, Field, FieldSource, Multiplicity,
    ObjectTypeDef, RecordType, Type, insert_field, multiplicity_type,
};

impl<'d> Derivation<'d, '_> {
    pub(super) fn insert_inverses(
        &mut self,
        declared_links: &[DeclaredLink<'d>],
        chains: &BTreeMap<&'d str, Vec<&'d ObjectTypeDef>>,
        records: &mut BTreeMap<String, RecordType>,
    ) {
        let ancestry = if declared_links
            .iter()
            .any(|declared| declared.link.inverse.is_some())
        {
            self.interface_ancestry()
        } else {
            BTreeMap::new()
        };
        let inherits = |interface: &str, target: &str| {
            ancestry
                .get(interface)
                .is_some_and(|names| names.contains(target))
        };

        let mut roles = BTreeMap::<(&str, &str), Vec<&DeclaredLink<'_>>>::new();
        for declared in declared_links {
            let Some(inverse) = &declared.link.inverse else {
                continue;
            };
            let target = declared.link.target.as_str();
            let holders = std::iter::once(target)
                .chain(chains.iter().filter_map(|(name, chain)| {
                    let reaches = chain.iter().any(|def| {
                        def.name.as_str() == target
                            || def
                                .implements
                                .iter()
                                .any(|interface| inherits(interface.as_str(), target))
                    });
                    (reaches && *name != target).then_some(*name)
                }))
                .chain(
                    self.interfaces
                        .keys()
                        .filter(|name| **name != target && inherits(name, target))
                        .copied(),
                );
            for holder in holders {
                roles
                    .entry((holder, inverse.as_str()))
                    .or_default()
                    .push(declared);
            }
        }
        for ((holder, role), declarations) in roles {
            let Some(first) = declarations.first() else {
                continue;
            };
            let element = self.inverse_element(first, &declarations, chains, &ancestry);
            let Some(element) = element else {
                self.errors.push(EnvError::MemberCollision {
                    record: holder.to_owned(),
                    member: role.to_owned(),
                });
                continue;
            };
            if let Some(record) = records.get_mut(holder) {
                insert_field(
                    self.errors,
                    holder,
                    &mut record.fields,
                    role,
                    Field {
                        ty: multiplicity_type(first.link.cardinality.from, false, element),
                        source: FieldSource::Inverse {
                            link: format!("{}.{}", first.source, first.link.id.as_str()),
                        },
                    },
                );
            }
        }
    }

    fn inverse_element(
        &mut self,
        first: &DeclaredLink<'d>,
        declarations: &[&DeclaredLink<'d>],
        chains: &BTreeMap<&'d str, Vec<&'d ObjectTypeDef>>,
        ancestry: &BTreeMap<&'d str, BTreeSet<&'d str>>,
    ) -> Option<Type> {
        if declarations.len() == 1 {
            return Some(Type::Record(first.source.to_owned()));
        }
        let sources: BTreeSet<_> = declarations.iter().map(|d| d.source).collect();
        if sources.len() != declarations.len()
            || declarations
                .iter()
                .any(|d| d.link.cardinality.from != Multiplicity::Many)
        {
            return None;
        }
        let common_object = chains
            .get(first.source)
            .into_iter()
            .flatten()
            .rev()
            .map(|d| d.name.as_str())
            .find(|ty| sources.iter().all(|source| self.record_narrows(source, ty)));
        let common_interfaces: Vec<&'d str> = ancestry
            .keys()
            .copied()
            .filter(|ty| sources.iter().all(|source| self.record_narrows(source, ty)))
            .collect();
        let mut superseded = BTreeSet::new();
        for &iface in &common_interfaces {
            if let Some(parents) = ancestry.get(iface) {
                for &parent in parents {
                    if parent != iface {
                        superseded.insert(parent);
                    }
                }
            }
        }
        let minimal_interfaces: Vec<&'d str> = common_interfaces
            .iter()
            .copied()
            .filter(|ty| {
                !common_object.is_some_and(|obj| self.record_narrows(obj, ty))
                    && !BTreeSet::contains(&superseded, ty)
            })
            .collect();
        let mut iter = common_object
            .into_iter()
            .chain(minimal_interfaces)
            .map(str::to_owned);
        let first_bound = iter.next()?;
        let mut current = Type::Record(first_bound);
        for next in iter {
            if let Type::Record(name) = current {
                current = self.interface_record_meet(name, next);
            }
        }
        Some(current)
    }
}
