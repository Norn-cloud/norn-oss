mod aliases;
mod refusals;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::SliceDeclaration;
use norn_ir::v2::core::{BinOp, Literal, Op, RulePayloadV3, UnOp};
use serde_json::{Value, json};

use super::super::{Writer, program::FUEL_ERROR};
use super::{
    Action, BindingMode, CoreType, EXT, MAX_RULES, Program, ResourceBinding, Result, Shape,
    Subject, array, at, check_writers, condition::proposal_condition, declared_fields, induction,
    input_shape, law_program, limited, projection,
};
use crate::obligations::{GENERATOR_PROFILE, exact_commitment};
use crate::receipt::ArtifactSetRef;
use crate::v2_ext::decode;

const STEPS: u64 = 1024;

struct Group<'a> {
    members: &'a [ResourceBinding],
    slice: &'a [SliceDeclaration],
    peers: &'a BTreeMap<&'a str, &'a Shape>,
    inputs: &'a Shape,
    action: &'a Value,
}

impl Group<'_> {
    fn assignments(
        &self,
        fields: &Shape,
        keys: &BTreeSet<&str>,
    ) -> Result<BTreeMap<String, Program>> {
        let mut writes = BTreeMap::new();
        for entry in array(at(self.action, "/writes")) {
            if !self
                .members
                .iter()
                .any(|m| at(entry, "/binding").as_str() == Some(m.name.as_str()))
            {
                continue;
            }
            let key = at(entry, "/property")
                .as_str()
                .ok_or("unnamed assignment")?;
            if !keys.contains(key) {
                continue;
            }
            limited(entry, &["binding", "objectType", "property", "rule"])?;
            let ty = fields.get(key).ok_or("unknown assignment type")?;
            let rhs = Program::for_proposal(
                decode(at(entry, "/rule"))?,
                self.slice,
                self.members,
                self.peers,
                self.inputs,
                fields,
                ty,
            )?;
            if writes.insert(key.to_owned(), rhs).is_some() {
                return Err(format!("repeated assignment to {key}"));
            }
        }
        Ok(writes)
    }

    fn guard(&self, rule: &RulePayloadV3, row: &Shape) -> Option<Program> {
        Program::for_proposal(
            rule.clone(),
            self.slice,
            self.members,
            self.peers,
            self.inputs,
            row,
            &CoreType::Bool,
        )
        .ok()
    }
}

pub(in super::super) fn shapes<'a>(
    subjects: impl Iterator<Item = &'a Subject<'a>>,
    named: &super::super::ResolvedTypes<'_, '_>,
) -> BTreeMap<&'a str, Shape> {
    subjects
        .filter(|s| s.boundaries.is_empty())
        .filter_map(|subject| {
            let object = at(at(subject.payload, EXT), "/object");
            let stored = at(subject.payload, "/objectType");
            let fields = declared_fields(
                subject,
                object,
                stored,
                true,
                named.get(subject.name).copied(),
            )
            .ok()?;
            Some((subject.name, fields))
        })
        .collect()
}

struct Context<'a> {
    fields: &'a Shape,
    shapes: &'a BTreeMap<&'a str, Shape>,
    subject: &'a Subject<'a>,
    bindings: [u8; 32],
    pins: &'a ArtifactSetRef,
}

impl<'a> Context<'a> {
    fn new(
        subject: &'a Subject<'a>,
        pins: &'a ArtifactSetRef,
        shapes: &'a BTreeMap<&'a str, Shape>,
    ) -> Result<Self> {
        check_writers(subject)?;
        if !subject.writers.values().any(|w| w.creates) {
            return Err("no constructor".into());
        }
        let fields = shapes
            .get(subject.name)
            .ok_or("inconsistent row declaration")?;
        Ok(Self {
            fields,
            shapes,
            subject,
            bindings: induction::binding(subject)?,
            pins,
        })
    }

    fn prove(&self, law: &str, raw: &Value, fuel: &mut TurnFuel) -> Result<Value> {
        fuel.charge(u64::from(super::condition::MAX_BINDINGS))
            .map_err(|_err| FUEL_ERROR)?;
        let target = law_program(self.subject, law, raw, self.fields)?;
        target.total_program()?;
        let keys = target.read_fields().collect::<BTreeSet<_>>();
        if keys.is_empty() {
            return Err("the predicate reads no direct fields".into());
        }
        let mut proofs = BTreeMap::new();
        for (id, writer) in &self.subject.writers {
            fuel.charge(u64::from(super::condition::MAX_BINDINGS))
                .map_err(|_err| FUEL_ERROR)?;
            let evidence = self
                .writer(law, &target, &keys, writer, fuel)
                .map_err(|why| format!("{id}: {why}"))?;
            proofs.insert(id, evidence);
        }
        let bytes =
            norn_canonical::canonical_json_exact_of(&proofs).map_err(|why| why.to_string())?;
        let digest = exact_commitment(
            b"norn.typed-row-preservation/1",
            &[
                GENERATOR_PROFILE.as_bytes(),
                self.pins.sha256.as_bytes(),
                self.subject.artifact.as_bytes(),
                law.as_bytes(),
                &bytes,
            ],
        )
        .map_err(|why| why.to_string())?;
        Ok(json!({"status":"checked-implication","digest":digest,"writerCertificates":proofs}))
    }

    fn writer(
        &self,
        law: &str,
        target: &Program,
        keys: &BTreeSet<&str>,
        site: &Writer<'_>,
        fuel: &mut TurnFuel,
    ) -> Result<Value> {
        let action = at(site.extension, "/action");
        let targets = aliases::Targets::load(self.subject.name, site, action)?;
        let mut inputs = input_shape(action)?;
        if let Some(raw) = action.get("systemParams") {
            let system: Shape =
                serde_json::from_value(raw.clone()).map_err(|why| why.to_string())?;
            if !system
                .keys()
                .all(|key| key.starts_with(norn_ir::v2::ingress::SYSTEM_PREFIX))
            {
                return Err("expected reserved system parameters".into());
            }
            inputs.extend(system);
        }
        let peers = targets
            .peers
            .iter()
            .filter_map(|(alias, ty)| {
                self.shapes
                    .get(ty.as_str())
                    .map(|fields| (alias.as_str(), fields))
            })
            .collect();
        let mut proofs = Vec::new();
        for members in &targets.groups {
            if !proofs.is_empty() {
                fuel.charge(u64::from(super::condition::MAX_BINDINGS))
                    .map_err(|_err| FUEL_ERROR)?;
            }
            let group = Group {
                members,
                slice: &targets.slice,
                peers: &peers,
                inputs: &inputs,
                action,
            };
            proofs.push(self.case(law, target, keys, &group, fuel)?);
        }
        aliases::bundle(proofs)
    }

    fn case(
        &self,
        law: &str,
        target: &Program,
        keys: &BTreeSet<&str>,
        group: &Group<'_>,
        fuel: &mut TurnFuel,
    ) -> Result<Value> {
        let binding = group
            .members
            .first()
            .ok_or("missing proposal binding")?
            .clone();
        let writes = group.assignments(self.fields, keys)?;
        let mut row = Shape::new();
        for key in target
            .read_fields()
            .chain(writes.values().flat_map(Program::read_fields))
        {
            row.insert(
                key.to_owned(),
                self.fields
                    .get(key)
                    .ok_or("unknown pre-state field")?
                    .clone(),
            );
        }
        projection::check_size(&row)?;
        let guards = array(at(group.action, "/preconditions"));
        let mut sources = refusals::Sources::default();
        let refusals = if writes.is_empty() {
            Vec::new()
        } else {
            sources.collect(guards, fuel, |rule| {
                group.guard(rule, &row).filter(linear_guard)
            })?
        };
        let proposal = Action {
            binding,
            needs_peer: false,
            inputs: group.inputs.clone(),
            writes,
            refusals,
            lifecycle: None,
            sampled_day: None,
        };
        let projected = projection::Projection::new(
            &row,
            &proposal,
            [target],
            proposal.refusals.iter().enumerate(),
        )?;
        let core = proposal_condition(&row, target, &projected)?;
        let mut proof = induction::certify(law, core, self.bindings, projected.scale, STEPS, fuel)?;
        if let Some(data) = proof.as_object_mut() {
            data.insert(
                "checkedFields".to_owned(),
                json!(row.keys().collect::<Vec<_>>()),
            );
            let (omitted, weakened) = sources.counts(guards.len(), &projected.refusals);
            let peers = projected
                .writes
                .values()
                .copied()
                .chain(projected.refusals.iter().map(|(_, p)| *p))
                .flat_map(Program::peer_reads)
                .collect::<BTreeSet<_>>();
            data.insert("peerReads".to_owned(), json!(peers));
            data.insert("omittedRefusals".to_owned(), json!(omitted));
            data.insert("weakenedRefusals".to_owned(), json!(weakened));
            data.insert(
                "bindings".to_owned(),
                json!(group.members.iter().map(|b| &b.name).collect::<Vec<_>>()),
            );
        }
        Ok(proof)
    }
}

pub(super) fn linear_guard(guard: &Program) -> bool {
    guard
        .total_program()
        .is_ok_and(|program| linear_block(&program.body, &BTreeSet::new()))
}

fn linear_block(
    block: &norn_ir::v2::core::Block,
    outer: &BTreeSet<norn_ir::v2::idx::ValueId>,
) -> bool {
    let mut constants = outer.clone();
    block.lets.iter().all(|term| {
        let ty = term.ty.non_optional();
        if !super::condition::exact_type(ty)
            || ty.decimal_parts().is_some_and(|(dec, _)| dec.scale > 18)
        {
            return false;
        }
        if matches!(&term.op, Op::Param { .. } | Op::Read { .. })
            && !crate::obligations::solver::numeric_domain_fits_certificate(ty)
        {
            return false;
        }
        if matches!(&term.ty, CoreType::Option { .. }) {
            return matches!(
                &term.op,
                Op::Read { .. }
                    | Op::Param { .. }
                    | Op::Const {
                        value: Literal::None
                    }
            );
        }
        if let Op::If {
            then, otherwise, ..
        } = &term.op
        {
            return linear_block(then, &constants) && linear_block(otherwise, &constants);
        }
        match &term.op {
            Op::Const { .. } => {
                constants.insert(term.id);
                return true;
            }
            Op::Un {
                fun: UnOp::Neg,
                arg,
            } if constants.contains(arg) => {
                constants.insert(term.id);
                return true;
            }
            Op::Bin {
                fun: fun @ (BinOp::Add | BinOp::Sub | BinOp::Mul),
                lhs,
                rhs,
            } => {
                let left = constants.contains(lhs);
                let right = constants.contains(rhs);
                if left && right {
                    constants.insert(term.id);
                }
                return *fun != BinOp::Mul || left || right;
            }
            _ => {}
        }
        matches!(
            &term.op,
            Op::Read { .. }
                | Op::Param { .. }
                | Op::Bin {
                    fun: BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Ge
                        | BinOp::Gt
                        | BinOp::Le
                        | BinOp::Lt
                        | BinOp::And
                        | BinOp::Or,
                    ..
                }
                | Op::Unwrap { .. }
                | Op::Un {
                    fun: UnOp::Neg | UnOp::Not | UnOp::Len | UnOp::Trim | UnOp::IsSome,
                    ..
                }
        )
    })
}

pub(in super::super) fn assess(
    subject: &Subject<'_>,
    pins: &ArtifactSetRef,
    shapes: &BTreeMap<&str, Shape>,
    fuel: &mut TurnFuel,
) -> serde_json::Map<String, Value> {
    let context = Context::new(subject, pins, shapes);
    let writers = subject.writers.keys().collect::<Vec<_>>();
    subject
        .effective_laws()
        .map(|(law, raw)| {
            let mut entry = context
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|ctx| ctx.prove(law, raw, fuel))
                .unwrap_or_else(|why| json!({"status":"unknown","reason":why}));
            if let Some(record) = entry.as_object_mut() {
                record.insert("scope".to_owned(), json!("typed_row_proposals"));
                record.insert("reachability".to_owned(), json!("unknown"));
                record.insert("writers".to_owned(), json!(writers));
            }
            (law.clone(), entry)
        })
        .collect()
}
