use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::closure::LawPolicy;
use norn_ir::v2::core::{
    BinOp, CoreProgram, Literal, Op, RulePayloadV3, RuleVersionV3, TallyFilter, UnOp,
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

pub type ListLaws = BTreeMap<ObjectTypeName, Vec<ListLaw>>;

struct Stated {
    rule: RulePayloadV3,
    subject: ObjectTypeName,
    role: String,
    unless_empty: bool,
    only: Option<(String, String)>,
    owner_fields: BTreeSet<String>,
    member_fields: BTreeSet<String>,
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

fn list_fields(ty: &CoreType) -> Option<BTreeSet<String>> {
    let CoreType::List { elem, .. } = ty else {
        return None;
    };
    let CoreType::Record { members } = elem.as_ref() else {
        return None;
    };
    Some(members.keys().cloned().collect())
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
    let mut lists = Vec::new();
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
                member_fields.extend(fields);
            } else {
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
        let roles = every
            .into_iter()
            .map(|name| (name.clone(), rules.roles_of(&name)))
            .collect();
        Self {
            rules,
            roles,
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
        let mut found = Vec::<Relation>::new();
        for (member, roles) in &self.roles {
            if child
                .as_ref()
                .is_some_and(|child| self.can_be(member, child))
            {
                continue;
            }
            let leads = roles
                .iter()
                .filter(|(_, held)| self.can_be(owner, &held.target));
            let expected = self
                .rules
                .role_target(law.subject.as_str(), role)
                .is_some_and(|target| self.can_be(member, &target));
            let (mut single, mut named) = (false, false);
            for (holder, held) in leads {
                single |= !held.to_many;
                if held.inverse.as_deref() != Some(role) {
                    continue;
                }
                if held.to_many {
                    return Err(format!(
                        "{}.{} names {role} as its inverse and can lead to several records",
                        holder.as_str(),
                        held.id
                    ));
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

    fn fields(&self, owner: &ObjectTypeName, law: &ListLaw) -> Result<(), String> {
        let members = law.relations.iter().flat_map(|relation| &relation.members);
        let members = members.map(|name| (name, &law.member_fields));
        for (name, fields) in members.chain([(owner, &law.owner_fields)]) {
            for field in fields {
                if !self.rules.stores_field(name, field) {
                    return Err(format!("{} stores no field {field}", name.as_str()));
                }
            }
        }
        Ok(())
    }
}

fn bound(stated: &Stated, known: &Known<'_>) -> Result<Vec<(ObjectTypeName, ListLaw)>, String> {
    let owners = known.types.get(&stated.subject).into_iter().flatten();
    let mut out = Vec::new();
    for owner in owners {
        let relations = known.relations(owner, stated)?;
        if relations.is_empty() {
            continue;
        }
        let law = ListLaw {
            rule: stated.rule.clone(),
            role: stated.role.clone(),
            unless_empty: stated.unless_empty,
            only: stated.only.clone(),
            relations,
            owner_fields: stated.owner_fields.clone(),
            member_fields: stated.member_fields.clone(),
        };
        known.fields(owner, &law)?;
        out.push((owner.clone(), law));
    }
    Ok(out)
}

pub(super) fn of_document(payload: &Value, rules: &RuleContracts) -> Option<Result<bool, String>> {
    let law = stated(payload)?;
    Some(law.and_then(|law| Ok(!bound(&law, &Known::new(rules))?.is_empty())))
}

pub fn list_laws(
    artifacts: &[ArtifactEnvelope],
    rules: &RuleContracts,
) -> Result<ListLaws, String> {
    let mut laws = Vec::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Law {
            continue;
        }
        let Some(law) = stated(&payload_json(artifact)) else {
            continue;
        };
        laws.push(law.map_err(|reason| format!("{}: {reason}", artifact.artifact_id))?);
    }
    let mut out = ListLaws::new();
    if laws.is_empty() {
        return Ok(out);
    }
    let known = Known::new(rules);
    for law in &laws {
        let held =
            bound(law, &known).map_err(|reason| format!("{}: {reason}", law.rule.rule_id))?;
        for (owner, law) in held {
            out.entry(owner).or_default().push(law);
        }
    }
    Ok(out)
}

pub fn touched_types(artifacts: &[ArtifactEnvelope]) -> Result<BTreeSet<String>, String> {
    if artifacts
        .iter()
        .all(|held| held.kind() != ArtifactKind::Law)
    {
        return Ok(BTreeSet::new());
    }
    let rules = RuleContracts::readable(artifacts);
    let interfaces = rules.interfaces_of_each();
    let mut out = BTreeSet::new();
    for (owner, laws) in list_laws(artifacts, &rules)? {
        let relations = laws.iter().flat_map(|law| &law.relations);
        for name in relations.flat_map(|held| &held.members).chain([&owner]) {
            let above = rules.ancestors(name).into_iter().chain([name]);
            out.extend(above.map(|held| held.as_str().to_owned()));
            let stated = interfaces.get(name.as_str()).into_iter().flatten();
            out.extend(stated.map(|held| held.as_str().to_owned()));
        }
    }
    Ok(out)
}
