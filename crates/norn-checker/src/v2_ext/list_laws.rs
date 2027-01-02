use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv, admit_core};
use norn_ir::v2::closure::LawPolicy;
use norn_ir::v2::core::{
    BinOp, CoreProgram, Literal, Op, ReadSource, RulePayloadV3, RuleVersionV3, TallyFilter, UnOp,
};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::RowComparison;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant, LinkId, ObjectTypeName};
use serde_json::Value;

use super::{at, payload_json};
use crate::inherited_rules::{RuleContracts, StatedRole};

const OWNER: &str = "self";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldBy {
    Member,
    Owner,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub holder: ObjectTypeName,
    pub link: LinkId,
    pub members: BTreeSet<ObjectTypeName>,
    pub held_by: HeldBy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListLaw {
    pub rule: RulePayloadV3,
    pub role: String,
    pub unless_empty: bool,
    pub only: Option<(String, String)>,
    pub relations: Vec<Relation>,
    pub owner_fields: BTreeSet<String>,
    pub member_fields: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unbound {
    pub types: BTreeSet<ObjectTypeName>,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListLaws {
    pub by_owner: BTreeMap<ObjectTypeName, Vec<ListLaw>>,
    pub unbound: Vec<Unbound>,
}

impl ListLaws {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_owner.is_empty() && self.unbound.is_empty()
    }
}

struct Stated {
    rule: RulePayloadV3,
    subject: ObjectTypeName,
    role: String,
    unless_empty: bool,
    only: Option<(String, String)>,
    owner_fields: BTreeSet<String>,
    member_fields: BTreeSet<String>,
    read: Vec<(bool, String, CoreType)>,
}

fn admitted(program: &CoreProgram) -> Result<(), String> {
    let env = CoreEnv {
        aliases: BTreeMap::from([(OWNER.to_owned(), ReadSource::Snapshot)]),
        budget: norn_core::fuel::V2_RULE_FUEL,
    };
    let core = admit_core(program.clone(), &env).map_err(|error| error.to_string())?;
    if core.range() == &Abs::Bool {
        Ok(())
    } else {
        Err("it doesn't answer with true or false".to_owned())
    }
}

fn family(ty: &CoreType) -> Option<&'static str> {
    match ty {
        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_) => Some("number"),
        CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency => Some("text"),
        CoreType::Bool => Some("boolean"),
        CoreType::Option { inner } => family(inner),
        CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn stored_family(kind: &str) -> Option<&'static str> {
    match kind {
        "integer" | "decimal" => Some("number"),
        "text" | "enum" => Some("text"),
        "boolean" => Some("boolean"),
        _ => None,
    }
}

fn literal(program: &CoreProgram, id: ValueId) -> Option<&Literal> {
    let binding = program.body.lets.iter().find(|held| held.id == id)?;
    if let Op::Const { value } = &binding.op {
        Some(value)
    } else {
        None
    }
}

fn op(program: &CoreProgram, id: ValueId) -> Option<&Op> {
    let binding = program.body.lets.iter().find(|held| held.id == id)?;
    Some(&binding.op)
}

fn list_fields(ty: &CoreType) -> Option<&BTreeMap<String, CoreType>> {
    let CoreType::List { elem, .. } = ty else {
        return None;
    };
    let CoreType::Record { members } = elem.as_ref() else {
        return None;
    };
    Some(members)
}

fn asks_for_any(condition: &CoreProgram, role: &str) -> bool {
    let Some(Op::Bin {
        fun: BinOp::Gt,
        lhs,
        rhs,
    }) = op(condition, condition.body.result)
    else {
        return false;
    };
    let Some(Op::Un {
        fun: UnOp::Len,
        arg,
    }) = op(condition, *lhs)
    else {
        return false;
    };
    let reads_role = matches!(op(condition, *arg), Some(Op::Read { path })
        if path.alias == OWNER && path.hops.is_empty() && path.property.as_str() == role);
    reads_role && matches!(literal(condition, *rhs), Some(Literal::Int(0)))
}

fn only_equal(program: &CoreProgram, filter: &TallyFilter) -> Option<(String, String)> {
    let wanted = match literal(program, filter.rhs)? {
        Literal::Enum(text) | Literal::Text(text) => text.clone(),
        Literal::Bool(_)
        | Literal::Int(_)
        | Literal::Decimal(_)
        | Literal::Date(_)
        | Literal::None => return None,
    };
    (filter.cmp == RowComparison::Equal).then(|| (filter.field.clone(), wanted))
}

fn reads_a_list(program: &CoreProgram) -> bool {
    let mut found = false;
    program.each_let(&mut |held| {
        found |= matches!(&held.op, Op::Read { .. }) && list_fields(&held.ty).is_some();
    });
    found
}

fn stated(payload: &Value) -> Option<Result<Stated, String>> {
    if at(payload, "/response/kind").as_str() != Some("predicate") {
        return None;
    }
    let expression = at(payload, "/response/expression");
    let program: CoreProgram = serde_json::from_value(expression.clone()).ok()?;
    reads_a_list(&program).then(|| read(payload, program))
}

fn read(payload: &Value, program: CoreProgram) -> Result<Stated, String> {
    for part in ["timing", "exceptions"] {
        let held = at(payload, &format!("/{part}"));
        if !held.is_null() && held.as_array().is_none_or(|items| !items.is_empty()) {
            return Err(format!("it states {part}, which a save can't decide"));
        }
    }
    let modality = at(payload, "/modality");
    if at(modality, "/kind").as_str().or_else(|| modality.as_str()) != Some("always") {
        return Err("a law over linked records has to hold always".to_owned());
    }
    let (Some(id), Some(subject)) = (
        at(payload, "/id").as_str(),
        at(payload, "/subject").as_str(),
    ) else {
        return Err("it has no id or no subject".to_owned());
    };
    if !program.params.is_empty() || !program.tables.is_empty() {
        return Err("it takes parameters or tables, which a save can't supply".to_owned());
    }
    admitted(&program)?;
    let mut lists = Vec::new();
    let mut typed = Vec::new();
    let (mut owner_fields, mut member_fields) = (BTreeSet::new(), BTreeSet::new());
    let mut filters = Vec::new();
    for binding in &program.body.lets {
        if let Op::Read { path } = &binding.op
            && path.alias == OWNER
            && path.hops.is_empty()
        {
            let property = path.property.as_str().to_owned();
            if let Some(fields) = list_fields(&binding.ty) {
                lists.push(property);
                member_fields.extend(fields.keys().cloned());
                let fields = fields.iter();
                typed.extend(fields.map(|(field, ty)| (false, field.clone(), ty.clone())));
            } else {
                typed.push((true, property.clone(), binding.ty.clone()));
                owner_fields.insert(property);
            }
        } else if let Op::Tally { filter, .. } = &binding.op {
            filters.push(filter.as_ref());
        } else if !matches!(&binding.op, Op::Const { .. } | Op::Bin { .. }) {
            return Err(
                "it may only compare sums and counts of one list with the record's own fields"
                    .to_owned(),
            );
        }
    }
    let [role] = lists.as_slice() else {
        return Err("it has to read exactly one list of linked records".to_owned());
    };
    let only = match filters.as_slice() {
        [Some(filter)] => only_equal(&program, filter),
        _ => None,
    };
    let condition = at(payload, "/condition");
    let unless_empty = if condition.is_null() {
        false
    } else {
        let condition: CoreProgram = serde_json::from_value(condition.clone())
            .map_err(|error| format!("its condition can't be read: {error}"))?;
        admitted(&condition)?;
        if !asks_for_any(&condition, role) {
            return Err("its condition may only ask whether the list has any record".to_owned());
        }
        true
    };
    let subject = ObjectTypeName(subject.to_owned());
    Ok(Stated {
        role: role.clone(),
        unless_empty,
        only,
        owner_fields,
        member_fields,
        read: typed,
        rule: RulePayloadV3 {
            rule_id: id.to_owned(),
            rule_version: RuleVersionV3::default(),
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: vec![Invariant::snapshot(subject.clone())],
            program,
            bound: None,
            on_unknown: LawPolicy::default(),
        },
        subject,
    })
}

struct Known<'a> {
    rules: &'a RuleContracts,
    roles: Vec<(ObjectTypeName, Vec<(ObjectTypeName, StatedRole)>)>,
    types: super::law_flow::TypesByKind,
}

impl<'a> Known<'a> {
    fn new(rules: &'a RuleContracts) -> Self {
        let types = rules.types_by_kind();
        let every: BTreeSet<_> = types.values().flatten().cloned().collect();
        let by_type = every
            .into_iter()
            .map(|name| (name.clone(), rules.roles_of(&name)))
            .collect();
        Self {
            rules,
            roles: by_type,
            types,
        }
    }

    fn can_be(&self, name: &ObjectTypeName, kind: &str) -> bool {
        self.types
            .get(&ObjectTypeName(kind.to_owned()))
            .is_some_and(|known| known.contains(name))
    }

    fn relations(&self, owner: &ObjectTypeName, law: &Stated) -> Result<Vec<Relation>, String> {
        let role = law.role.as_str();
        let own = self
            .roles
            .iter()
            .find(|(name, _)| name == owner)
            .and_then(|(_, roles)| roles.iter().find(|(_, held)| held.id == role));
        let child = self.rules.owned_child(owner, role);
        let target = self.rules.role_target(law.subject.as_str(), role);
        let mut found = Vec::<Relation>::new();
        for (member, roles) in &self.roles {
            let several = |(_, held): &&(ObjectTypeName, StatedRole)| {
                held.to_many
                    && held.inverse.as_deref() == Some(role)
                    && self.can_be(owner, &held.target)
            };
            if let Some((holder, held)) = roles.iter().find(several) {
                return Err(format!(
                    "{}.{} names {role} as its inverse and can lead to several records",
                    holder.as_str(),
                    held.id
                ));
            }
            if child
                .as_ref()
                .is_some_and(|child| self.can_be(member, child))
            {
                continue;
            }
            let leads = roles
                .iter()
                .filter(|(_, held)| self.can_be(owner, &held.target));
            let expected = target
                .as_ref()
                .is_some_and(|target| self.can_be(member, target));
            let (mut single, mut named) = (false, false);
            for (holder, held) in leads {
                single |= !held.to_many;
                if held.inverse.as_deref() != Some(role) {
                    continue;
                }
                named = true;
                let link = LinkId(held.id.clone());
                let known = found
                    .iter_mut()
                    .find(|known| known.holder == *holder && known.link == link);
                if let Some(known) = known {
                    known.members.insert(member.clone());
                } else {
                    found.push(Relation {
                        holder: holder.clone(),
                        link,
                        members: BTreeSet::from([member.clone()]),
                        held_by: HeldBy::Member,
                    });
                }
            }
            if expected && single && !named {
                return Err(format!(
                    "{} leads to one {} and doesn't name {role} as the inverse, so its records wouldn't be counted",
                    member.as_str(),
                    owner.as_str()
                ));
            }
        }
        if own.is_none() && child.is_none() && target.is_none() && found.is_empty() {
            return Err(format!(
                "{} has no list {role} of linked records",
                owner.as_str()
            ));
        }
        if let Some((holder, held)) = own {
            if !found.is_empty() {
                return Err(format!(
                    "{}.{role} is stored on both ends, so the two can disagree",
                    owner.as_str()
                ));
            }
            if !held.to_many {
                return Err(format!(
                    "{}.{role} leads to one record only",
                    owner.as_str()
                ));
            }
            let members = self.types.get(&ObjectTypeName(held.target.clone()));
            found.push(Relation {
                holder: holder.clone(),
                link: LinkId(held.id.clone()),
                members: members.cloned().unwrap_or_default(),
                held_by: HeldBy::Owner,
            });
        }
        Ok(found)
    }

    fn fields(
        &self,
        owner: &ObjectTypeName,
        law: &ListLaw,
        typed: &[(bool, String, CoreType)],
    ) -> Result<(), String> {
        let members = law.relations.iter().flat_map(|relation| &relation.members);
        let members = members.map(|name| (false, name, &law.member_fields));
        for (own, name, fields) in members.chain([(true, owner, &law.owner_fields)]) {
            for field in fields {
                if !self.rules.stores_field(name, field) {
                    return Err(format!("{} stores no field {field}", name.as_str()));
                }
            }
            for (_, field, ty) in typed.iter().filter(|(of_owner, ..)| *of_owner == own) {
                let stored = self.rules.field_kind(name, field).and_then(stored_family);
                if let (Some(stored), Some(read)) = (stored, family(ty))
                    && stored != read
                {
                    return Err(format!(
                        "it reads {}.{field} as a {read}, and the field holds a {stored}",
                        name.as_str()
                    ));
                }
            }
        }
        Ok(())
    }

    fn near(&self, subject: &ObjectTypeName) -> BTreeSet<ObjectTypeName> {
        let owners = self.types.get(subject).cloned().unwrap_or_default();
        let mut found = owners.clone();
        for (name, roles) in &self.roles {
            for (_, held) in roles {
                let target = ObjectTypeName(held.target.clone());
                let targets = self.types.get(&target);
                if owners.contains(name) && held.to_many {
                    found.extend(targets.into_iter().flatten().cloned());
                } else if targets.is_some_and(|ends| !ends.is_disjoint(&owners)) {
                    found.insert(name.clone());
                }
            }
        }
        found
    }

    fn marked(&self, owner: &ObjectTypeName, law: &ListLaw) -> Option<String> {
        let members = law.relations.iter().flat_map(|held| &held.members);
        let mut read = members
            .map(|name| (name, &law.member_fields))
            .chain([(owner, &law.owner_fields)]);
        read.find(|(name, fields)| self.rules.is_marked(name, fields))
            .map(|(name, _)| {
                format!(
                    "it reads protected values of {}, and a save would tell them to people without access",
                    name.as_str()
                )
            })
    }
}

fn bound(stated: &Stated, known: &Known<'_>) -> Result<Vec<(ObjectTypeName, ListLaw)>, String> {
    let owners = known.types.get(&stated.subject).into_iter().flatten();
    let mut out = Vec::new();
    for owner in owners {
        let relations = known.relations(owner, stated)?;
        let law = ListLaw {
            rule: stated.rule.clone(),
            role: stated.role.clone(),
            unless_empty: stated.unless_empty,
            only: stated.only.clone(),
            relations,
            owner_fields: stated.owner_fields.clone(),
            member_fields: stated.member_fields.clone(),
        };
        known.fields(owner, &law, &stated.read)?;
        if law.relations.is_empty() {
            if law.unless_empty {
                continue;
            }
            return Err(format!(
                "no record can be linked to {} as {}, and the law doesn't leave out an empty list",
                owner.as_str(),
                law.role
            ));
        }
        out.push((owner.clone(), law));
    }
    Ok(out)
}

pub(super) fn of_document(payload: &Value, rules: &RuleContracts) -> Option<Result<bool, String>> {
    let law = stated(payload)?;
    Some(law.and_then(|law| {
        let known = Known::new(rules);
        let held = bound(&law, &known)?;
        let marked = held
            .iter()
            .find_map(|(owner, law)| known.marked(owner, law));
        if let Some(reason) = marked {
            return Err(reason);
        }
        let declared = rules.role_target(law.subject.as_str(), &law.role).is_some();
        if held.is_empty() && !declared {
            return Err(format!(
                "{} has no list {} of linked records",
                law.subject.as_str(),
                law.role
            ));
        }
        Ok(!held.is_empty())
    }))
}

#[must_use]
pub fn list_laws(artifacts: &[ArtifactEnvelope], rules: &RuleContracts) -> ListLaws {
    let documents = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
        .map(|artifact| (artifact.artifact_id.as_str(), payload_json(artifact)));
    let laws: Vec<_> = documents
        .filter_map(|(id, payload)| {
            let subject = at(&payload, "/subject").as_str().unwrap_or_default();
            let subject = ObjectTypeName(subject.to_owned());
            Some((id, subject, stated(&payload)?))
        })
        .collect();
    let mut out = ListLaws::default();
    if laws.is_empty() {
        return out;
    }
    let known = Known::new(rules);
    for (id, subject, law) in laws {
        match law.and_then(|law| bound(&law, &known)) {
            Ok(held) => {
                for (owner, law) in held {
                    out.by_owner.entry(owner).or_default().push(law);
                }
            }
            Err(reason) => out.unbound.push(Unbound {
                types: known.near(&subject),
                reason: format!("{id}: {reason}"),
            }),
        }
    }
    out
}

#[must_use]
pub fn touched_types(artifacts: &[ArtifactEnvelope]) -> BTreeSet<String> {
    if artifacts
        .iter()
        .all(|held| held.kind() != ArtifactKind::Law)
    {
        return BTreeSet::new();
    }
    let rules = RuleContracts::readable(artifacts);
    let interfaces = rules.interfaces_of_each();
    let laws = list_laws(artifacts, &rules);
    let mut touched: BTreeSet<&ObjectTypeName> =
        laws.unbound.iter().flat_map(|law| &law.types).collect();
    for (owner, laws) in &laws.by_owner {
        let relations = laws.iter().flat_map(|law| &law.relations);
        touched.extend(relations.flat_map(|held| &held.members).chain([owner]));
    }
    let mut out = BTreeSet::new();
    for name in touched {
        let above = rules.ancestors(name).into_iter().chain([name]);
        out.extend(above.map(|held| held.as_str().to_owned()));
        let stated = interfaces.get(name.as_str()).into_iter().flatten();
        out.extend(stated.map(|held| held.as_str().to_owned()));
    }
    out
}
