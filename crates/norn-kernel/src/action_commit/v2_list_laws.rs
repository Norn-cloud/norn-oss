use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::list_laws::{HeldBy, ListLaw, Relation};
use norn_ir::v2::label::ImplicitRead;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId, RuntimeValue};

use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::{
    CellHost, CoreEnv, FUEL_BUDGET, FactKey, Idx, IfcSummary, JsonObject, LabelCatalog, LabelExpr,
    LinkKey, LinkReadTarget, ReadPath, ReadSource, Refused, Snapshot, TypeCatalog, Value, ValueId,
    View, admit, core, occurrences, present, rule_refusal, unwired,
};
use crate::cell_host::{FactVersion, LinkMutation, LinkReadExpectation};
use crate::commit::{CanonicalKey, CommitModel};
use crate::limits::{MAX_LIST_EDGES, MAX_LIST_KEY_BYTES};

type Owners<'p> = BTreeMap<(CanonicalKey, String), (FactKey, &'p ListLaw)>;
type Members = BTreeMap<CanonicalKey, (FactKey, Option<LinkKey>)>;
pub(in crate::action_commit::v2_exec) type Judged = (Vec<WriteLaw>, Vec<LinkReadExpectation>);

struct Changed {
    key: FactKey,
    object_type: ObjectTypeName,
    before: Option<JsonObject>,
    after: Option<JsonObject>,
}

struct Counted<'p, X> {
    owner: FactKey,
    law: &'p ListLaw,
    any: bool,
    records: Result<Vec<RuntimeValue>, Refused<X>>,
}

pub(in crate::action_commit::v2_exec) struct Lists<'p, X> {
    counted: Vec<Counted<'p, X>>,
    edges: Vec<(FactKey, Relation, Vec<LinkReadTarget>)>,
}

impl<X> Lists<'_, X> {
    pub(in crate::action_commit::v2_exec) const fn is_empty(&self) -> bool {
        self.counted.is_empty()
    }
}

struct Turn<'a> {
    model: CommitModel<'a, 'a>,
    pending: BTreeMap<CanonicalKey, &'a FactKey>,
    deleted: BTreeSet<CanonicalKey>,
}

impl Turn<'_> {
    fn named(&self, key: &FactKey) -> FactKey {
        let held = self.pending.get(&self.model.canonical_key(key));
        held.map_or_else(|| key.clone(), |key| (*key).clone())
    }

    fn deletes(&self, key: &FactKey) -> bool {
        self.deleted.contains(&self.model.canonical_key(key))
    }
}

fn differs(change: &Changed, fields: &BTreeSet<String>) -> bool {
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
    fn laws_on_lists(&self) -> impl Iterator<Item = (&ObjectTypeName, &ListLaw)> {
        let laws = self.list_laws.iter();
        laws.flat_map(|(owner, laws)| laws.iter().map(move |law| (owner, law)))
    }

    pub(in crate::action_commit::v2_exec) fn lists_touched<'t>(
        &self,
        labels: &LabelCatalog,
        types: impl Iterator<Item = &'t ObjectTypeName>,
    ) -> Option<LabelExpr> {
        let types: BTreeSet<&ObjectTypeName> = types.collect();
        let mut parts = Vec::new();
        for (owner, law) in self.laws_on_lists() {
            let members = || law.relations.iter().flat_map(|held| &held.members);
            if !types.contains(owner) && !members().any(|member| types.contains(member)) {
                continue;
            }
            let fields = law.owner_fields.iter().map(|field| (owner, field));
            let fields = fields.chain(
                members().flat_map(|member| law.member_fields.iter().map(move |f| (member, f))),
            );
            parts.extend(fields.map(|(held, field)| LabelExpr::Static {
                label: self.label(labels, held, field),
            }));
            parts.extend(members().chain([owner]).map(|held| LabelExpr::Static {
                label: self.object_label(labels, held),
            }));
        }
        (!parts.is_empty()).then_some(LabelExpr::Join { parts })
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

    fn changes(&self, deleted: &BTreeSet<FactKey>) -> Result<Vec<Changed>, Refused<H::Error>> {
        let written = self.pending.iter();
        let written = written
            .filter(|(key, _)| !deleted.contains(*key))
            .map(|(key, values)| (key, Some(values.clone())));
        let mut out = Vec::new();
        for (key, after) in written.chain(deleted.iter().map(|key| (key, None))) {
            let before = self
                .host
                .load(key)
                .map_err(super::super::super::host_failure)?;
            out.push(Changed {
                object_type: self.concrete(key)?,
                before: before.values,
                key: key.clone(),
                after,
            });
        }
        Ok(out)
    }

    fn stored_edges(
        &self,
        (at, from_member): (&FactKey, bool),
        relation: &Relation,
    ) -> Result<Vec<LinkReadTarget>, Refused<H::Error>> {
        let link = relation.link.as_str();
        let forward = from_member == (relation.held_by == HeldBy::Member);
        let read = if forward {
            self.host
                .read_link_targets(at, link, MAX_LIST_EDGES, MAX_LIST_KEY_BYTES)
        } else {
            let held = (&relation.holder, link);
            self.host
                .read_link_sources(at, held, MAX_LIST_EDGES, MAX_LIST_KEY_BYTES)
        };
        read.map_err(super::super::super::host_failure)?
            .ok_or_else(|| {
                unwired(&format!(
                    "the records linked through {}.{link} can't all be read",
                    relation.holder.as_str()
                ))
            })
    }

    fn owners(
        &self,
        turn: &Turn<'_>,
        changes: &[Changed],
        lists: &mut Lists<'p, H::Error>,
    ) -> Result<Owners<'p>, Refused<H::Error>> {
        let policy = self.policy;
        let mut found: Vec<(FactKey, &'p ObjectTypeName, &'p ListLaw)> = Vec::new();
        for change in changes {
            for (owner, law) in policy.laws_on_lists() {
                if change.object_type == *owner && differs(change, &law.owner_fields) {
                    found.push((change.key.clone(), owner, law));
                }
                let member = |held: &&Relation| held.members.contains(&change.object_type);
                if change.before.is_none() || !differs(change, &law.member_fields) {
                    continue;
                }
                for relation in law.relations.iter().filter(member) {
                    let edges = self.stored_edges((&change.key, true), relation)?;
                    for edge in &edges {
                        let end = match relation.held_by {
                            HeldBy::Member => &edge.key.target,
                            HeldBy::Owner => &edge.key.source,
                        };
                        found.push((end.clone(), owner, law));
                    }
                    lists
                        .edges
                        .push((change.key.clone(), reversed(relation), edges));
                }
            }
        }
        for write in self.links {
            for (owner, law) in policy.laws_on_lists() {
                for relation in &law.relations {
                    if write.key.link != relation.link.as_str() {
                        continue;
                    }
                    let (end, member) = match relation.held_by {
                        HeldBy::Member => (&write.key.target, &write.key.source),
                        HeldBy::Owner => (&write.key.source, &write.key.target),
                    };
                    if relation.members.contains(&self.concrete(member)?) {
                        found.push((end.clone(), owner, law));
                    }
                }
            }
        }
        let mut out = Owners::new();
        for (key, owner, law) in found {
            if !turn.deletes(&key) && self.concrete(&key)? == *owner {
                let id = (turn.model.canonical_key(&key), law.rule.rule_id.clone());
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
            let edges = self.stored_edges((owner, false), relation)?;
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
                if changed.get(&turn.model.canonical_link(&edge.key)) != Some(&false) {
                    let (_, member) = ends(&edge.key);
                    found.insert(canonical(&member), (member, Some(edge.key.clone())));
                }
            }
            for (key, _) in changed.iter().filter(|(_, added)| **added) {
                let (end, member) = ends(key);
                let listed = relation
                    .members
                    .contains(&self.concrete(&turn.named(&member))?);
                if canonical(&end) == canonical(owner) && listed {
                    found.entry(canonical(&member)).or_insert((member, None));
                }
            }
            lists.edges.push((owner.clone(), relation.clone(), edges));
        }
        found.retain(|member, _| !turn.deleted.contains(member));
        if found.len() > MAX_LIST_EDGES {
            return Err(unwired(&format!(
                "{} adds up more records than one save can read",
                law.rule.rule_id
            )));
        }
        Ok(found)
    }

    fn record_read(
        &self,
        (alias, key): (&str, &FactKey),
        fields: &BTreeSet<String>,
        edge: Option<LinkKey>,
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
        if let Some(edge) = edge {
            snapshot.1.insert(field(alias, ""), vec![edge]);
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
            edges: Vec::new(),
        };
        if self.policy.list_laws.is_empty() {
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
        let owners = self.owners(&turn, &changes, &mut lists)?;
        for (at, (owner, law)) in owners.into_values().enumerate() {
            let alias = format!("$list.{at}");
            let sink = (&mut *snapshot, &mut *summary);
            let held = self.record_read((&alias, &owner), &law.owner_fields, None, sink)?;
            if held.is_none() {
                return Err(unwired(&format!(
                    "{} is about a record that doesn't exist",
                    law.rule.rule_id
                )));
            }
            let members = self.members(&turn, &owner, law, &mut lists)?;
            let any = !members.is_empty();
            let mut records = Ok(Vec::new());
            for (index, (member, edge)) in members.into_values().enumerate() {
                let member = turn.named(&member);
                let alias = format!("{alias}.{index}");
                let sink = (&mut *snapshot, &mut *summary);
                let values = self.record_read((&alias, &member), &law.member_fields, edge, sink)?;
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
        let mut reads = BTreeMap::new();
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
            reads.insert(path.clone(), value);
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
        let mut laws = Vec::new();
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
        let mut reads = Vec::<LinkReadExpectation>::new();
        for (at, relation, targets) in lists.edges {
            let held_by = (relation.held_by == HeldBy::Member).then_some(relation.holder);
            let link = relation.link.as_str().to_owned();
            let known = |held: &LinkReadExpectation| {
                held.source == at && held.link == link && held.held_by == held_by
            };
            if !reads.iter().any(known) {
                reads.push(LinkReadExpectation {
                    source: at,
                    link,
                    held_by,
                    targets,
                });
            }
        }
        Ok((laws, reads))
    }
}

fn reversed(relation: &Relation) -> Relation {
    Relation {
        held_by: match relation.held_by {
            HeldBy::Member => HeldBy::Owner,
            HeldBy::Owner => HeldBy::Member,
        },
        ..relation.clone()
    }
}
