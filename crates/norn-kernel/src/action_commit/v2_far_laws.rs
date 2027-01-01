use std::collections::{BTreeMap, BTreeSet};

use norn_checker::inherited_rules::RuleContracts;
use norn_checker::v2_ext::list_laws::{HeldBy, Relation, Unbound};
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::label::{IfcSummary, LabelExpr};

use super::list_laws::{Changed, Consulted, Lists, Turn, differs};
use super::{
    CellHost, FactKey, LabelCatalog, LinkId, ObjectTypeName, ReadPath, Refused, Snapshot,
    TypeCatalog, View, law_flow,
};
use crate::cell_host::LinkMutation;
use crate::commit::CanonicalKey;

#[derive(Debug, Clone, PartialEq)]
struct Hop {
    link: LinkId,
    holders: BTreeSet<ObjectTypeName>,
    reached: BTreeSet<ObjectTypeName>,
}

#[derive(Debug, Clone, PartialEq)]
struct FarRead {
    hops: Vec<Hop>,
    fields: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::action_commit::v2_exec) struct FarLaw {
    owner: ObjectTypeName,
    pub(super) rule: RulePayloadV3,
    fields: BTreeSet<String>,
    reads: Vec<FarRead>,
}

#[derive(Debug, Default)]
pub(in crate::action_commit::v2_exec) struct Touched<'t> {
    pub(in crate::action_commit::v2_exec) whole: BTreeSet<&'t ObjectTypeName>,
    pub(in crate::action_commit::v2_exec) fields: BTreeSet<(&'t ObjectTypeName, &'t str)>,
    pub(in crate::action_commit::v2_exec) links: BTreeSet<(&'t ObjectTypeName, &'t str)>,
}

pub(super) type Judged<'p> = (FactKey, &'p FarLaw);

impl FarLaw {
    pub(super) const fn owner(&self) -> &ObjectTypeName {
        &self.owner
    }
}

impl FarRead {
    fn reaches(&self, held: &ObjectTypeName) -> bool {
        self.hops.iter().any(|hop| hop.reached.contains(held))
    }

    fn ends_at(&self, held: &ObjectTypeName) -> bool {
        self.hops
            .last()
            .is_some_and(|hop| hop.reached.contains(held))
    }

    fn leads_on(&self, from: &ObjectTypeName, link: &str) -> Vec<usize> {
        let next = self.hops.iter().skip(1);
        let pairs = self.hops.iter().zip(next).enumerate();
        pairs
            .filter(|(_, (at, next))| at.reached.contains(from) && next.link.as_str() == link)
            .map(|(index, _)| index.saturating_add(1))
            .collect()
    }

    fn starts_with(&self, link: &str) -> bool {
        self.hops
            .first()
            .is_some_and(|hop| hop.link.as_str() == link)
    }
}

impl super::V2Policy {
    fn named_above(&self, law: &FarLaw, named: &ObjectTypeName, held: &ObjectTypeName) -> bool {
        *held == law.owner
            && named != held
            && !self
                .laws
                .get(named)
                .is_some_and(|laws| laws.contains(&law.rule))
    }

    pub(in crate::action_commit::v2_exec) fn index_far_laws(&mut self, contracts: &RuleContracts) {
        let target = |from: &ObjectTypeName, link: &LinkId| self.link_target(from, link);
        let (mut found, mut unbound) = (Vec::new(), Vec::new());
        for (owner, payloads) in &self.laws {
            for rule in payloads {
                let mut reads = Vec::<FarRead>::new();
                let linked = law_flow::linked_reads(&rule.program, owner, &self.types, &target);
                for (path, stages) in linked {
                    let Some(stages) = stages else {
                        unbound.push(Unbound {
                            types: BTreeSet::from([owner.clone()]),
                            reason: format!(
                                "{} reads through a link that {} doesn't lead on",
                                rule.rule_id,
                                owner.as_str()
                            ),
                        });
                        continue;
                    };
                    let mut from = BTreeSet::from([owner.clone()]);
                    let mut hops = Vec::new();
                    for (link, reached) in path.hops.iter().zip(stages) {
                        let roles = from.iter().flat_map(|held| contracts.roles_of(held));
                        let holders = roles
                            .filter(|(_, role)| role.id == link.as_str())
                            .map(|(holder, _)| holder)
                            .collect();
                        from.clone_from(&reached);
                        hops.push(Hop {
                            link: link.clone(),
                            holders,
                            reached,
                        });
                    }
                    let field = path.property.as_str().to_owned();
                    if let Some(known) = reads.iter_mut().find(|known| known.hops == hops) {
                        known.fields.insert(field);
                    } else {
                        reads.push(FarRead {
                            hops,
                            fields: BTreeSet::from([field]),
                        });
                    }
                }
                if reads.is_empty() {
                    continue;
                }
                let own = rule.program.read_paths().into_iter();
                let own = own.filter(|path| path.hops.is_empty());
                found.push(FarLaw {
                    owner: owner.clone(),
                    rule: rule.clone(),
                    fields: own.map(|path| path.property.as_str().to_owned()).collect(),
                    reads,
                });
            }
        }
        self.far_laws = found;
        self.list_laws.unbound.extend(unbound);
    }

    pub(in crate::action_commit::v2_exec) fn linked_fields(
        &self,
        reached: &ObjectTypeName,
    ) -> BTreeSet<&str> {
        let reads = self.far_laws.iter().flat_map(|law| &law.reads);
        reads
            .filter(|read| self.can_be(reached).any(|held| read.ends_at(held)))
            .flat_map(|read| &read.fields)
            .chain(self.listed_fields(reached))
            .map(String::as_str)
            .collect()
    }

    #[must_use]
    pub fn types_read_from_afar(&self) -> BTreeSet<&ObjectTypeName> {
        let reads = self.far_laws.iter().flat_map(|law| &law.reads);
        let reached = reads
            .flat_map(|read| &read.hops)
            .flat_map(|hop| &hop.reached);
        let reached: BTreeSet<_> = reached.collect();
        let mut named = reached.clone();
        named.extend(
            self.types
                .iter()
                .filter(|(_, held)| held.iter().any(|held| reached.contains(held)))
                .map(|(name, _)| name),
        );
        named
    }

    pub(super) fn read_from_afar(&self, held: &ObjectTypeName) -> bool {
        let mut reads = self.far_laws.iter().flat_map(|law| &law.reads);
        reads.any(|read| self.can_be(held).any(|held| read.reaches(held)))
    }

    pub(in crate::action_commit::v2_exec) fn far_laws_touched(
        &self,
        labels: &LabelCatalog,
        touched: &Touched<'_>,
    ) -> Option<Consulted<'_>> {
        let meets = |law: &FarLaw, read: &FarRead| {
            let mut whole = touched.whole.iter();
            let mut fields = touched.fields.iter();
            let mut links = touched.links.iter();
            whole.any(|held| self.can_be(held).any(|held| read.reaches(held)))
                || fields.any(|(held, field)| {
                    read.fields.contains(*field) && self.can_be(held).any(|held| read.ends_at(held))
                })
                || links.any(|(named, link)| {
                    self.can_be(named).any(|held| {
                        !read.leads_on(held, link).is_empty()
                            || read.starts_with(link) && self.named_above(law, named, held)
                    })
                })
        };
        let (mut parts, mut types) = (Vec::new(), BTreeSet::new());
        for law in &self.far_laws {
            if !law.reads.iter().any(|read| meets(law, read)) {
                continue;
            }
            types.insert(&law.owner);
            parts.push(self.object_label(labels, &law.owner));
            let own = law.fields.iter();
            parts.extend(own.map(|field| self.label(labels, &law.owner, field)));
            for read in &law.reads {
                types.extend(read.hops.iter().flat_map(|hop| &hop.reached));
                let passed = read.hops.iter().flat_map(|hop| &hop.reached);
                parts.extend(passed.map(|held| self.object_label(labels, held)));
                for held in read.hops.last().into_iter().flat_map(|hop| &hop.reached) {
                    let fields = read.fields.iter();
                    parts.extend(fields.map(|field| self.label(labels, held, field)));
                }
            }
        }
        let parts: Vec<_> = parts
            .into_iter()
            .map(|label| LabelExpr::Static { label })
            .collect();
        (!parts.is_empty()).then_some((LabelExpr::Join { parts }, types))
    }
}

impl<'p, H: CellHost + ?Sized> View<'p, H> {
    fn leading_to(
        &self,
        turn: &Turn<'_>,
        at: &FactKey,
        (hop, from): (&Hop, &BTreeSet<ObjectTypeName>),
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Vec<FactKey>, Refused<H::Error>> {
        let canonical = |key: &FactKey| turn.model.canonical_key(key);
        let writes = self
            .links
            .iter()
            .filter(|write| write.key.link == hop.link.as_str());
        let mut found = Vec::new();
        for holder in &hop.holders {
            let relation = Relation {
                holder: holder.clone(),
                link: hop.link.clone(),
                members: BTreeSet::new(),
                held_by: HeldBy::Member,
            };
            let edges = self.stored_edges(turn, (at, false), &relation, lists)?;
            for edge in &edges {
                let edge = turn.model.canonical_link(&edge.key);
                let removed = writes.clone().any(|write| {
                    matches!(write.mutation, LinkMutation::Remove)
                        && turn.model.canonical_link(&write.key) == edge
                });
                if !removed {
                    found.push(edge.source);
                }
            }
        }
        let added = writes.filter(|write| {
            matches!(write.mutation, LinkMutation::Add { .. })
                && canonical(&write.key.target) == canonical(at)
        });
        found.extend(added.map(|write| write.key.source.clone()));
        let mut sources = BTreeMap::new();
        for key in found {
            let key = self.exact(&turn.named(&key))?;
            if from.contains(&key.object_type) {
                sources.entry(canonical(&key)).or_insert(key);
            }
        }
        Ok(sources.into_values().collect())
    }

    fn far_starts(
        &self,
        turn: &Turn<'_>,
        changes: &[Changed],
        (law, read): (&FarLaw, &FarRead),
    ) -> Result<Vec<(FactKey, usize)>, Refused<H::Error>> {
        let mut starts = Vec::new();
        for change in changes {
            let held = &change.key.object_type;
            if change.after.is_none() {
                let passed = read.hops.iter().enumerate();
                starts.extend(
                    passed
                        .filter(|(_, hop)| hop.reached.contains(held))
                        .map(|(at, _)| (change.key.clone(), at.saturating_add(1))),
                );
            } else if change.before.is_some() && read.ends_at(held) && differs(change, &read.fields)
            {
                starts.push((change.key.clone(), read.hops.len()));
            }
        }
        for write in self.links {
            let source = self.exact(&turn.named(&write.key.source))?;
            let named = &write.key.source.object_type;
            if read.starts_with(&write.key.link)
                && self.policy.named_above(law, named, &source.object_type)
            {
                starts.push((source.clone(), 0));
            }
            let places = read.leads_on(&source.object_type, &write.key.link);
            starts.extend(places.into_iter().map(|at| (source.clone(), at)));
        }
        Ok(starts)
    }

    pub(super) fn far_owners(
        &self,
        turn: &Turn<'_>,
        changes: &[Changed],
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Vec<Judged<'p>>, Refused<H::Error>> {
        let mut out = BTreeMap::<(usize, CanonicalKey), Judged<'p>>::new();
        for (index, law) in self.policy.far_laws.iter().enumerate() {
            let owner = BTreeSet::from([law.owner.clone()]);
            for read in &law.reads {
                for (start, place) in self.far_starts(turn, changes, (law, read))? {
                    let mut reached = vec![start];
                    for at in (0..place).rev() {
                        let Some(hop) = read.hops.get(at) else {
                            break;
                        };
                        let before = at.checked_sub(1).and_then(|at| read.hops.get(at));
                        let from = before.map_or(&owner, |hop| &hop.reached);
                        let mut sources = BTreeMap::new();
                        for key in &reached {
                            for source in self.leading_to(turn, key, (hop, from), lists)? {
                                sources.insert(turn.model.canonical_key(&source), source);
                            }
                            if lists.is_refused() {
                                return Ok(Vec::new());
                            }
                        }
                        reached = sources.into_values().collect();
                    }
                    for key in reached {
                        if !turn.deletes(&key) {
                            let id = (index, turn.model.canonical_key(&key));
                            out.entry(id).or_insert_with(|| (turn.named(&key), law));
                        }
                    }
                }
            }
        }
        Ok(out.into_values().collect())
    }

    pub(super) fn read_far(
        &self,
        catalog: &TypeCatalog<'_>,
        owners: &[Judged<'p>],
        (snapshot, summary): (&mut Snapshot, &mut IfcSummary),
    ) -> Result<(), Refused<H::Error>> {
        for (at, (owner, law)) in owners.iter().enumerate() {
            let alias = format!("$far.{at}");
            let paths: Vec<_> = law
                .rule
                .program
                .read_paths()
                .into_iter()
                .chain([ReadPath {
                    alias: String::new(),
                    hops: Vec::new(),
                    property: norn_ir::PropertyId(String::new()),
                }])
                .map(|path| ReadPath {
                    alias: alias.clone(),
                    ..path
                })
                .collect();
            let aliases = BTreeMap::from([(alias, owner)]);
            self.reads_after(catalog, (&aliases, &paths), snapshot, summary)?;
        }
        Ok(())
    }
}
