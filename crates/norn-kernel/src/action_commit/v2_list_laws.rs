use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::list_laws::{HeldBy, ListLaw, Relation};
use norn_ir::v2::label::ImplicitRead;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId, RuntimeValue};

use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::{
    CellHost, CoreEnv, FUEL_BUDGET, FactKey, Idx, IfcSummary, JsonObject, LabelCatalog, LabelExpr,
    LinkKey, LinkReadTarget, ReadPath, ReadSource, Refused, Snapshot, TypeCatalog, Value, ValueId,
    View, admit, core, far_laws, occurrences, present, rule_refusal, unwired,
};
use crate::cell_host::{FactVersion, LinkMutation, LinkReadExpectation};
use crate::commit::{CanonicalKey, CommitModel};
use crate::limits::{MAX_LIST_EDGES, MAX_LIST_KEY_BYTES};

type Owners<'p> = BTreeMap<(CanonicalKey, usize), (FactKey, &'p ListLaw)>;
type Held<'p> = (usize, &'p ObjectTypeName, &'p ListLaw);
type Members = BTreeMap<CanonicalKey, FactKey>;
type Edge = (CanonicalKey, String, Option<ObjectTypeName>);
pub(in crate::action_commit::v2_exec) type Consulted<'p> =
    (LabelExpr, BTreeSet<&'p ObjectTypeName>);
pub(in crate::action_commit::v2_exec) type Judged = (Vec<WriteLaw>, Vec<LinkReadExpectation>);

pub(super) struct Changed {
    pub(super) key: FactKey,
    pub(super) before: Option<JsonObject>,
    pub(super) after: Option<JsonObject>,
}

struct Counted<'p, X> {
    owner: FactKey,
    law: &'p ListLaw,
    any: bool,
    records: Result<Vec<RuntimeValue>, Refused<X>>,
}

pub(in crate::action_commit::v2_exec) struct Lists<'p, X> {
    counted: Vec<Counted<'p, X>>,
    far: Vec<far_laws::Judged<'p>>,
    edges: BTreeMap<Edge, (FactKey, Vec<LinkReadTarget>)>,
    read: usize,
    refused: Option<Refused<X>>,
}

impl<X> Lists<'_, X> {
    pub(in crate::action_commit::v2_exec) fn is_empty(&self) -> bool {
        self.counted.is_empty()
            && self.far.is_empty()
            && self.edges.is_empty()
            && self.refused.is_none()
    }

    pub(super) const fn is_refused(&self) -> bool {
        self.refused.is_some()
    }

    fn refuse(&mut self, refused: Refused<X>) {
        self.refused.get_or_insert(refused);
    }
}

pub(super) struct Turn<'a> {
    pub(super) model: CommitModel<'a, 'a>,
    pending: BTreeMap<CanonicalKey, &'a FactKey>,
    deleted: BTreeSet<CanonicalKey>,
}

impl Turn<'_> {
    pub(super) fn named(&self, key: &FactKey) -> FactKey {
        let held = self.pending.get(&self.model.canonical_key(key));
        held.map_or_else(|| key.clone(), |key| (*key).clone())
    }

    pub(super) fn deletes(&self, key: &FactKey) -> bool {
        self.deleted.contains(&self.model.canonical_key(key))
    }
}

pub(super) fn differs(change: &Changed, fields: &BTreeSet<String>) -> bool {
    let (Some(before), Some(after)) = (&change.before, &change.after) else {
        return true;
    };
    let held = |values: &JsonObject, field: &str| {
        let value = values.get(field).cloned();
        value.filter(|value| *value != RuntimeValue::Null)
    };
    fields
        .iter()
        .any(|field| held(before, field) != held(after, field))
}

fn kept(law: &ListLaw, values: &JsonObject) -> bool {
    law.only.as_ref().is_none_or(|(field, wanted)| {
        !matches!(values.get(field), Some(RuntimeValue::String(held)) if held != wanted)
    })
}

fn record(law: &ListLaw, values: &JsonObject) -> RuntimeValue {
    let fields = law.member_fields.iter().map(|field| {
        let value = values.get(field).cloned();
        (field.clone(), value.unwrap_or(RuntimeValue::Null))
    });
    RuntimeValue::Object(fields.collect())
}

fn field(alias: &str, property: &str) -> ReadPath {
    ReadPath {
        alias: alias.to_owned(),
        hops: Vec::new(),
        property: PropertyId(property.to_owned()),
    }
}

impl super::V2Policy {
    fn laws_on_lists(&self) -> impl Iterator<Item = Held<'_>> {
        let laws = self.list_laws.by_owner.iter();
        laws.flat_map(|(owner, laws)| laws.iter().map(move |law| (owner, law)))
            .enumerate()
            .map(|(at, (owner, law))| (at, owner, law))
    }

    pub(super) fn can_be<'t>(
        &'t self,
        named: &'t ObjectTypeName,
    ) -> impl Iterator<Item = &'t ObjectTypeName> {
        let below = self.types.get(named).into_iter().flatten();
        below.chain([named])
    }

    pub(in crate::action_commit::v2_exec) fn may_be_one(
        &self,
        left: &FactKey,
        right: &FactKey,
    ) -> bool {
        let covers = |above: &FactKey, below: &FactKey| {
            let mut kinds = self.can_be(&above.object_type);
            kinds.any(|kind| *kind == below.object_type)
        };
        left.key == right.key && (covers(left, right) || covers(right, left))
    }

    pub(super) fn listed_fields<'t>(
        &'t self,
        named: &ObjectTypeName,
    ) -> impl Iterator<Item = &'t String> {
        self.laws_on_lists().flat_map(move |(_, owner, law)| {
            let owns = self.can_be(named).any(|held| held == owner);
            let belongs = self.can_be(named).any(|held| {
                let mut relations = law.relations.iter();
                relations.any(|relation| relation.members.contains(held))
            });
            let fields = owns.then_some(&law.owner_fields).into_iter();
            fields
                .chain(belongs.then_some(&law.member_fields))
                .flatten()
        })
    }

    fn lists_read(&self, named: &ObjectTypeName) -> bool {
        self.can_be(named).any(|held| {
            self.laws_on_lists().any(|(_, owner, law)| {
                let mut relations = law.relations.iter();
                owner == held || relations.any(|relation| relation.members.contains(held))
            })
        })
    }

    pub(in crate::action_commit::v2_exec) fn lists_touched<'t, X>(
        &'t self,
        labels: &LabelCatalog,
        types: impl Iterator<Item = &'t ObjectTypeName>,
    ) -> Result<Option<Consulted<'t>>, Refused<X>> {
        let types: BTreeSet<&ObjectTypeName> = types.flat_map(|held| self.can_be(held)).collect();
        for law in &self.list_laws.unbound {
            if law.types.iter().any(|held| types.contains(held)) {
                return Err(unwired(&format!("a law can't be applied: {}", law.reason)));
            }
        }
        let (mut parts, mut read) = (Vec::new(), BTreeSet::new());
        for (_, owner, law) in self.laws_on_lists() {
            let members = || law.relations.iter().flat_map(|held| &held.members);
            if !types.contains(owner) && !members().any(|member| types.contains(member)) {
                continue;
            }
            let fields = law.owner_fields.iter().map(|field| (owner, field));
            let fields = fields.chain(
                members().flat_map(|member| law.member_fields.iter().map(move |f| (member, f))),
            );
            read.extend(members().chain([owner]));
            parts.extend(fields.map(|(held, field)| LabelExpr::Static {
                label: self.label(labels, held, field),
            }));
            parts.extend(members().chain([owner]).map(|held| LabelExpr::Static {
                label: self.object_label(labels, held),
            }));
        }
        Ok((!parts.is_empty()).then_some((LabelExpr::Join { parts }, read)))
    }
}

impl<'p, H: CellHost + ?Sized> View<'p, H> {
    fn concrete(&self, key: &FactKey) -> Result<ObjectTypeName, Refused<H::Error>> {
        let found = self
            .host
            .load_reference(key, MAX_LIST_KEY_BYTES)
            .map_err(super::super::super::host_failure)?;
        let known = found.and_then(|found| found.concrete_type);
        Ok(known.unwrap_or_else(|| key.object_type.clone()))
    }

    pub(super) fn exact(&self, key: &FactKey) -> Result<FactKey, Refused<H::Error>> {
        Ok(FactKey::new(self.concrete(key)?.0, key.key.clone()))
    }

    fn changes(&self, deleted: &BTreeSet<FactKey>) -> Result<Vec<Changed>, Refused<H::Error>> {
        let written = self.pending.iter();
        let written = written
            .filter(|(key, _)| !deleted.contains(*key))
            .map(|(key, values)| (key, Some(values.clone())));
        let mut out = Vec::new();
        let changed = written.chain(deleted.iter().map(|key| (key, None)));
        for (key, after) in changed.filter(|(key, _)| {
            self.policy.lists_read(&key.object_type) || self.policy.read_from_afar(&key.object_type)
        }) {
            let before = self
                .host
                .load(key)
                .map_err(super::super::super::host_failure)?;
            out.push(Changed {
                key: self.exact(key)?,
                before: before.values,
                after,
            });
        }
        Ok(out)
    }

    pub(super) fn stored_edges(
        &self,
        turn: &Turn<'_>,
        (at, from_member): (&FactKey, bool),
        relation: &Relation,
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Vec<LinkReadTarget>, Refused<H::Error>> {
        let link = relation.link.as_str();
        let forward = from_member == (relation.held_by == HeldBy::Member);
        let held_by = (!forward).then(|| relation.holder.clone());
        let id = (turn.model.canonical_key(at), link.to_owned(), held_by);
        if lists.is_refused() {
            return Ok(Vec::new());
        }
        if let Some((_, edges)) = lists.edges.get(&id) {
            return Ok(edges.clone());
        }
        let read = if forward {
            self.host
                .read_link_targets(at, link, MAX_LIST_EDGES, MAX_LIST_KEY_BYTES)
        } else {
            let held = (&relation.holder, link);
            self.host
                .read_link_sources(at, held, MAX_LIST_EDGES, MAX_LIST_KEY_BYTES)
        };
        let read = read.map_err(super::super::super::host_failure)?;
        let Some(edges) = read else {
            lists.refuse(unwired(&format!(
                "the records linked through {}.{link} can't all be read",
                relation.holder.as_str()
            )));
            return Ok(Vec::new());
        };
        lists.read = lists.read.saturating_add(edges.len().max(1));
        if lists.read > MAX_LIST_EDGES {
            lists.refuse(unwired(&format!(
                "one save can't read more than {MAX_LIST_EDGES} linked records to check its laws"
            )));
        }
        lists.edges.insert(id, (at.clone(), edges.clone()));
        Ok(edges)
    }

    fn owners(
        &self,
        turn: &Turn<'_>,
        changes: &[Changed],
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Owners<'p>, Refused<H::Error>> {
        let policy = self.policy;
        let mut found: Vec<(FactKey, Held<'p>)> = Vec::new();
        for change in changes {
            for (at, owner, law) in policy.laws_on_lists() {
                if change.key.object_type == *owner && differs(change, &law.owner_fields) {
                    found.push((change.key.clone(), (at, owner, law)));
                }
                let member = |held: &&Relation| held.members.contains(&change.key.object_type);
                if change.before.is_none() || !differs(change, &law.member_fields) {
                    continue;
                }
                for relation in law.relations.iter().filter(member) {
                    let edges = self.stored_edges(turn, (&change.key, true), relation, lists)?;
                    for edge in &edges {
                        let end = match relation.held_by {
                            HeldBy::Member => &edge.key.target,
                            HeldBy::Owner => &edge.key.source,
                        };
                        found.push((end.clone(), (at, owner, law)));
                    }
                }
            }
        }
        for write in self.links {
            for (at, owner, law) in policy.laws_on_lists() {
                for relation in &law.relations {
                    if write.key.link != relation.link.as_str() {
                        continue;
                    }
                    let (end, member) = match relation.held_by {
                        HeldBy::Member => (&write.key.target, &write.key.source),
                        HeldBy::Owner => (&write.key.source, &write.key.target),
                    };
                    if relation
                        .members
                        .contains(&self.concrete(&turn.named(member))?)
                    {
                        found.push((end.clone(), (at, owner, law)));
                    }
                }
            }
        }
        let mut out = Owners::new();
        for (key, (at, owner, law)) in found {
            let key = self.exact(&turn.named(&key))?;
            if !turn.deletes(&key) && key.object_type == *owner {
                let id = (turn.model.canonical_key(&key), at);
                out.entry(id).or_insert_with(|| (turn.named(&key), law));
            }
        }
        Ok(out)
    }

    fn members(
        &self,
        turn: &Turn<'_>,
        owner: &FactKey,
        law: &ListLaw,
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Members, Refused<H::Error>> {
        let canonical = |key: &FactKey| turn.model.canonical_key(key);
        let mut found = Members::new();
        for relation in &law.relations {
            let ends = |key: &LinkKey| match relation.held_by {
                HeldBy::Member => (key.target.clone(), key.source.clone()),
                HeldBy::Owner => (key.source.clone(), key.target.clone()),
            };
            let edges = self.stored_edges(turn, (owner, false), relation, lists)?;
            let changed: BTreeMap<LinkKey, bool> = self
                .links
                .iter()
                .filter(|write| write.key.link == relation.link.as_str())
                .map(|write| {
                    let added = matches!(write.mutation, LinkMutation::Add { .. });
                    (turn.model.canonical_link(&write.key), added)
                })
                .collect();
            for edge in &edges {
                let (_, member) = ends(&edge.key);
                let member = self.exact(&turn.named(&member))?;
                if changed.get(&turn.model.canonical_link(&edge.key)) != Some(&false)
                    && relation.members.contains(&member.object_type)
                {
                    found.insert(canonical(&member), member);
                }
            }
            for (key, _) in changed.iter().filter(|(_, added)| **added) {
                let (end, member) = ends(key);
                let member = self.exact(&turn.named(&member))?;
                let listed = relation.members.contains(&member.object_type);
                if canonical(&end) == canonical(owner) && listed {
                    found.entry(canonical(&member)).or_insert(member);
                }
            }
        }
        found.retain(|member, _| !turn.deleted.contains(member));
        Ok(found)
    }

    fn record_read(
        &self,
        (alias, key): (&str, &FactKey),
        fields: &BTreeSet<String>,
        (snapshot, summary): (&mut Snapshot, &mut IfcSummary),
    ) -> Result<Option<JsonObject>, Refused<H::Error>> {
        let state = self
            .host
            .load(key)
            .map_err(super::super::super::host_failure)?;
        let paths: Vec<_> = fields
            .iter()
            .map(String::as_str)
            .chain([""])
            .map(|property| field(alias, property))
            .collect();
        if state.exists() {
            let held: (FactKey, FactVersion) = (key.clone(), state.version);
            snapshot
                .0
                .extend(paths.iter().map(|path| (path.clone(), held.clone())));
        }
        summary
            .implicit_reads
            .extend(paths.iter().map(|path| ImplicitRead {
                guard: ValueId::from_raw(0),
                label: occurrences(path, Vec::new(), &snapshot.0, &snapshot.1, &snapshot.2),
            }));
        Ok(self.pending.get(key).cloned().or(state.values))
    }

    pub(in crate::action_commit::v2_exec) fn read_lists(
        &self,
        catalog: &TypeCatalog<'_>,
        deleted: &BTreeSet<FactKey>,
        (snapshot, summary): (&mut Snapshot, &mut IfcSummary),
    ) -> Result<Lists<'p, H::Error>, Refused<H::Error>> {
        let mut lists = Lists {
            counted: Vec::new(),
            far: Vec::new(),
            edges: BTreeMap::new(),
            read: 0,
            refused: None,
        };
        if self.policy.list_laws.is_empty() && self.policy.far_laws.is_empty() {
            return Ok(lists);
        }
        let model = CommitModel::new(catalog);
        let turn = Turn {
            pending: self
                .pending
                .keys()
                .map(|key| (model.canonical_key(key), key))
                .collect(),
            deleted: deleted.iter().map(|key| model.canonical_key(key)).collect(),
            model,
        };
        let changes = self.changes(deleted)?;
        let far = self.far_owners(&turn, &changes, &mut lists)?;
        self.read_far(catalog, &far, (&mut *snapshot, &mut *summary))?;
        lists.far = far;
        let owners = self.owners(&turn, &changes, &mut lists)?;
        for (at, (owner, law)) in owners.into_values().enumerate() {
            if lists.refused.is_some() {
                break;
            }
            let alias = format!("$list.{at}");
            let sink = (&mut *snapshot, &mut *summary);
            let held = self.record_read((&alias, &owner), &law.owner_fields, sink)?;
            if held.is_none() {
                lists.refuse(unwired(&format!(
                    "{} is about a record that doesn't exist",
                    law.rule.rule_id
                )));
                continue;
            }
            let members = self.members(&turn, &owner, law, &mut lists)?;
            if lists.refused.is_some() {
                break;
            }
            let any = !members.is_empty();
            let mut records = Ok(Vec::new());
            for (index, member) in members.into_values().enumerate() {
                let member = turn.named(&member);
                let alias = format!("{alias}.{index}");
                let sink = (&mut *snapshot, &mut *summary);
                let values = self.record_read((&alias, &member), &law.member_fields, sink)?;
                if let Some(values) = values {
                    if let Ok(records) = &mut records
                        && kept(law, &values)
                    {
                        records.push(record(law, &values));
                    }
                } else {
                    records = Err(unwired(&format!(
                        "{} adds up a linked record that doesn't exist",
                        law.rule.rule_id
                    )));
                }
            }
            lists.counted.push(Counted {
                owner,
                law,
                any,
                records,
            });
        }
        for (at, (_, edges)) in lists.edges.values().enumerate() {
            if edges.is_empty() {
                continue;
            }
            let path = field(&format!("$edges.{at}"), "");
            let keys = edges.iter().map(|edge| edge.key.clone()).collect();
            snapshot.1.insert(path.clone(), keys);
            summary.implicit_reads.push(ImplicitRead {
                guard: ValueId::from_raw(0),
                label: occurrences(&path, Vec::new(), &snapshot.0, &snapshot.1, &snapshot.2),
            });
        }
        Ok(lists)
    }

    fn list_holds(
        &self,
        counted: Counted<'p, H::Error>,
        now_ms: u64,
    ) -> Result<bool, Refused<H::Error>> {
        let Counted {
            owner,
            law,
            any,
            records,
        } = counted;
        let records = records?;
        if law.unless_empty && !any {
            return Ok(true);
        }
        let env = CoreEnv {
            aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
            budget: FUEL_BUDGET,
        };
        let rule = admit(&law.rule, &env)?;
        let list = RuntimeValue::Array(records);
        let mut reads = Vec::with_capacity(rule.reads.len());
        for (path, ty) in &rule.reads {
            let Some(ty) = ty else {
                return Err(rule_refusal(&rule, "core.contract"));
            };
            let raw = if path.property.as_str() == law.role {
                list.clone()
            } else {
                let held = self.value(&owner, path.property.as_str())?;
                match held {
                    Some(held) => held,
                    None if matches!(ty, CoreType::Option { .. }) => continue,
                    None => return Err(rule_refusal(&rule, "core.read")),
                }
            };
            let value = core(present(ty), &raw).ok_or_else(|| rule_refusal(&rule, "core.read"))?;
            reads.push((path, value));
        }
        let timezone = self.policy.timezones.get(&owner.object_type);
        let day = super::super::effects::today_in(now_ms, timezone.map(String::as_str))?;
        if let Value::Bool(holds) = self.run(&rule, Vec::new(), reads, day)? {
            Ok(holds)
        } else {
            Err(rule_refusal(&rule, "core.contract"))
        }
    }

    pub(in crate::action_commit::v2_exec) fn list_laws(
        &self,
        lists: Lists<'p, H::Error>,
        now_ms: u64,
    ) -> Result<Judged, Refused<H::Error>> {
        if let Some(refused) = lists.refused {
            return Err(refused);
        }
        let mut laws = self.judge_linked(&lists.far, now_ms)?;
        for counted in lists.counted {
            let law = counted.law;
            let members = law.relations.iter().flat_map(|held| &held.members);
            let types = members.cloned().chain([self.concrete(&counted.owner)?]);
            let coverage = self.coverage_of(&types.collect(), now_ms);
            laws.push(WriteLaw {
                id: law.rule.rule_id.clone(),
                observation: LawObservation::Forall {
                    counterexample: !self.list_holds(counted, now_ms)?,
                },
                coverage,
                policy: law.rule.on_unknown.effective(),
            });
        }
        let reads = lists.edges.into_iter();
        let reads = reads.map(
            |((_, link, held_by), (source, targets))| LinkReadExpectation {
                source,
                link,
                held_by,
                targets,
            },
        );
        Ok((laws, reads.collect()))
    }
}
