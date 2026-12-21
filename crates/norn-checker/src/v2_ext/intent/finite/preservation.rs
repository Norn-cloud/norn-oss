mod aliases;
mod links;
mod refusals;
mod settings;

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

fn proposal_inputs(action: &Value) -> Result<Shape> {
    let mut inputs = input_shape(action)?;
    if let Some(raw) = action.get("systemParams") {
        let system: Shape = serde_json::from_value(raw.clone()).map_err(|why| why.to_string())?;
        if !system
            .keys()
            .all(|key| key.starts_with(norn_ir::v2::ingress::SYSTEM_PREFIX))
        {
            return Err("expected reserved system parameters".into());
        }
        inputs.extend(system);
    }
    settings::check_inputs(&inputs)?;
    Ok(inputs)
}

fn peer_shapes<'a>(
    targets: &'a aliases::Targets,
    shapes: &'a Shapes<'_>,
    include_amounts: bool,
) -> BTreeMap<&'a str, &'a Shape> {
    targets
        .peers
        .iter()
        .filter_map(|(alias, ty)| {
            shapes
                .get(ty.as_str())
                .map(|decl| (alias.as_str(), decl.shape(include_amounts)))
        })
        .collect()
}

struct Group<'a> {
    members: &'a [ResourceBinding],
    slice: &'a [SliceDeclaration],
    peers: &'a BTreeMap<&'a str, &'a Shape>,
    inputs: &'a Shape,
    action: &'a Value,
    reference: &'a links::Selection<'a>,
    settings: settings::Mode,
}

impl Group<'_> {
    fn assignment(&self, entry: &Value, key: &str, fields: &Shape) -> Result<Program> {
        limited(entry, &["binding", "objectType", "property", "rule"])?;
        let ty = fields.get(key).ok_or("unknown assignment type")?;
        self.proposal(decode(at(entry, "/rule"))?, fields, ty)
    }

    fn proposal(&self, mut rule: RulePayloadV3, row: &Shape, ty: &CoreType) -> Result<Program> {
        let inputs = self.settings.bind(&mut rule, self.inputs)?;
        Program::for_proposal(rule, self.slice, self.members, self.peers, &inputs, row, ty)
            .map(|program| program.identify_peers(&self.reference.aliases))
    }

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
            let rhs = self.assignment(entry, key, fields)?;
            if writes.insert(key.to_owned(), rhs).is_some() {
                return Err(format!("repeated assignment to {key}"));
            }
        }
        Ok(writes)
    }

    fn guard(&self, rule: &RulePayloadV3, row: &Shape) -> Option<Program> {
        self.proposal(rule.clone(), row, &CoreType::Bool).ok()
    }
}

pub(in super::super) struct Declaration<'a> {
    subject: &'a Subject<'a>,
    fields: Shape,
    with_amounts: Option<Shape>,
    effective: Option<&'a super::EffectiveObjectType>,
}

impl Declaration<'_> {
    fn shape(&self, include_amounts: bool) -> &Shape {
        if include_amounts && let Some(shape) = &self.with_amounts {
            return shape;
        }
        &self.fields
    }
}

pub(in super::super) type Shapes<'a> = BTreeMap<&'a str, Declaration<'a>>;

pub(in super::super) fn shapes<'a>(
    subjects: impl Iterator<Item = &'a Subject<'a>>,
    named: &super::super::ResolvedTypes<'_, 'a>,
) -> Shapes<'a> {
    subjects
        .filter(|s| s.boundaries.is_empty())
        .filter_map(|subject| {
            let object = at(at(subject.payload, EXT), "/object");
            let stored = at(subject.payload, "/objectType");
            let effective = named.get(subject.name).copied();
            let mut fields = declared_fields(subject, object, stored, true, effective).ok()?;
            let mut with_amounts = None;
            if let Some(entity) = effective {
                for p in &entity.properties {
                    if !p.markings.is_empty() && fields.contains_key(p.id.as_str()) {
                        with_amounts.get_or_insert_with(|| fields.clone());
                        fields.remove(p.id.as_str());
                    }
                }
            }
            Some((
                subject.name,
                Declaration {
                    subject,
                    fields,
                    with_amounts,
                    effective,
                },
            ))
        })
        .collect()
}

struct Predicate<'a> {
    law: &'a str,
    target: &'a Program,
    keys: BTreeSet<&'a str>,
    include_amounts: bool,
    linked: Option<&'a links::Dependencies<'a>>,
    binding: [u8; 32],
}

struct Context<'a> {
    declaration: &'a Declaration<'a>,
    shapes: &'a Shapes<'a>,
    references: Result<links::References<'a>>,
    subject: &'a Subject<'a>,
    bindings: [u8; 32],
    pins: &'a ArtifactSetRef,
}

impl<'a> Context<'a> {
    fn new(
        subject: &'a Subject<'a>,
        pins: &'a ArtifactSetRef,
        shapes: &'a Shapes<'a>,
    ) -> Result<Self> {
        check_writers(subject)?;
        if !subject.writers.values().any(|w| w.creates) {
            return Err("no constructor".into());
        }
        let declaration = shapes
            .get(subject.name)
            .ok_or("inconsistent row declaration")?;
        Ok(Self {
            declaration,
            shapes,
            subject,
            bindings: induction::binding(subject)?,
            references: links::References::new(subject),
            pins,
        })
    }

    fn prove(&self, law: &str, raw: &Value, fuel: &mut TurnFuel) -> Result<Value> {
        fuel.charge(u64::from(super::condition::MAX_BINDINGS))
            .map_err(|_err| FUEL_ERROR)?;
        let (target, linked) =
            match law_program(self.subject, law, raw, self.declaration.shape(true), None) {
                Ok(direct) => (direct, None),
                Err(why) => {
                    if self.subject.inherited.contains_key(law)
                        || !array(at(at(self.subject.payload, EXT), "/laws")).contains(raw)
                        || at(self.subject.payload, "/objectType/links").is_null()
                    {
                        return Err(why);
                    }
                    let parent = self.references.as_ref().map_err(Clone::clone)?.select(
                        raw,
                        self.subject,
                        self.shapes,
                        fuel,
                    )?;
                    let target = law_program(
                        self.subject,
                        law,
                        raw,
                        &self.declaration.fields,
                        Some(parent.law_target()),
                    )?;
                    if target.peer_reads().next().is_none() {
                        return Err(why);
                    }
                    (target, Some(parent))
                }
            };
        target.total_program()?;
        let keys = target.read_fields().collect::<BTreeSet<_>>();
        if keys.is_empty() && linked.is_none() {
            return Err("the predicate reads no direct fields".into());
        }
        let predicate = Predicate {
            law,
            target: &target,
            include_amounts: linked.is_none()
                && keys
                    .iter()
                    .any(|k| !self.declaration.fields.contains_key(*k)),
            keys,
            linked: linked.as_ref(),
            binding: linked
                .as_ref()
                .map_or(self.bindings, |p| p.bind(self.bindings)),
        };
        let mut proofs = BTreeMap::new();
        for (id, writer) in &self.subject.writers {
            fuel.charge(u64::from(super::condition::MAX_BINDINGS))
                .map_err(|_err| FUEL_ERROR)?;
            let evidence = self
                .writer(&predicate, writer, fuel)
                .map_err(|why| format!("{id}: {why}"))?;
            proofs.insert(id, evidence);
        }
        let mut evidence = json!({"writerCertificates":proofs});
        let data = evidence
            .as_object_mut()
            .ok_or("missing conditional certificate map")?;
        let (domain, body): (&[u8], &Value) = if let Some(parent) = linked {
            let fields = induction::linked_fields(std::iter::once(&target))?
                .ok_or("linked law needs a reference field")?;
            data.insert("linkedFields".to_owned(), fields);
            data.insert("pinnedRecord".to_owned(), parent.evidence()?);
            (b"norn.typed-linked-preservation/1", &evidence)
        } else {
            (
                b"norn.typed-row-preservation/1",
                at(&evidence, "/writerCertificates"),
            )
        };
        let bytes = norn_canonical::canonical_json_exact_of(body).map_err(|why| why.to_string())?;
        let digest = exact_commitment(
            domain,
            &[
                GENERATOR_PROFILE.as_bytes(),
                self.pins.sha256.as_bytes(),
                self.subject.artifact.as_bytes(),
                law.as_bytes(),
                &bytes,
            ],
        )
        .map_err(|why| why.to_string())?;
        let data = evidence
            .as_object_mut()
            .ok_or("missing conditional evidence")?;
        data.insert("status".to_owned(), json!("checked-implication"));
        data.insert("digest".to_owned(), json!(digest));
        Ok(evidence)
    }

    fn writer(
        &self,
        predicate: &Predicate<'_>,
        site: &Writer<'_>,
        fuel: &mut TurnFuel,
    ) -> Result<Value> {
        let action = at(site.extension, "/action");
        let targets = aliases::Targets::load(self.subject.name, site, action)?;
        let reference = match predicate.linked {
            Some(target) => target.selection(
                self.subject.name,
                &targets,
                action,
                self.references.as_ref().map_err(Clone::clone)?,
            )?,
            None => links::Selection::default(),
        };
        let inputs = proposal_inputs(action)?;
        let peers = peer_shapes(&targets, self.shapes, predicate.include_amounts);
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
                reference: &reference,
                settings: settings::Mode::EffectiveDay,
            };
            proofs.push(self.case(predicate, &group, fuel)?);
        }
        aliases::bundle(proofs)
    }

    fn case(
        &self,
        predicate: &Predicate<'_>,
        group: &Group<'_>,
        fuel: &mut TurnFuel,
    ) -> Result<Value> {
        let binding = group
            .members
            .first()
            .ok_or("missing proposal binding")?
            .clone();
        let target = predicate.target;
        let fields = self.declaration.shape(predicate.include_amounts);
        let writes = group.assignments(fields, &predicate.keys)?;
        let mut row = Shape::new();
        for key in target
            .read_fields()
            .chain(writes.values().flat_map(Program::read_fields))
        {
            row.insert(
                key.to_owned(),
                fields.get(key).ok_or("unknown pre-state field")?.clone(),
            );
        }
        projection::check_size(&row)?;
        let guards = array(at(group.action, "/preconditions"));
        let mut sources = refusals::Sources::default();
        let refusals = if writes.is_empty() && !group.reference.assigned {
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
            group.reference.assigned,
        )?;
        let core = if group.reference.assigned {
            super::condition::condition(&row, std::iter::empty(), target, &projected)?
        } else {
            proposal_condition(&row, target, &projected)?
        };
        let mut proof = induction::certify(
            predicate.law,
            core,
            predicate.binding,
            projected.scale,
            STEPS,
            fuel,
        )?;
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
        if matches!(&term.op, Op::Const { .. })
            || matches!(&term.op, Op::Un { fun: UnOp::Neg, arg } if constants.contains(arg))
        {
            constants.insert(term.id);
            return true;
        }
        if let Op::Bin {
            fun: fun @ (BinOp::Add | BinOp::Sub | BinOp::Mul),
            lhs,
            rhs,
        } = &term.op
        {
            let left = constants.contains(lhs);
            let right = constants.contains(rhs);
            if left && right {
                constants.insert(term.id);
            }
            return *fun != BinOp::Mul || left || right;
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
    shapes: &Shapes<'_>,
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
