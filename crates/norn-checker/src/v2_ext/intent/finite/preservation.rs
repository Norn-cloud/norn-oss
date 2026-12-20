use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::core::{BinOp, Op, UnOp};
use norn_ir::{SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use super::super::{Writer, program::FUEL_ERROR};
use super::{
    Action, BindingMode, CoreType, EXT, MAX_RULES, Program, ResourceBinding, Result, Shape,
    Subject, array, at, check_writers, condition::condition, declared_fields, induction,
    input_shape, limited, projection, trigger,
};
use crate::obligations::{GENERATOR_PROFILE, exact_commitment};
use crate::receipt::ArtifactSetRef;

const STEPS: u64 = 1024;

struct Context<'a> {
    fields: Shape,
    subject: &'a Subject<'a>,
    bindings: [u8; 32],
    pins: &'a ArtifactSetRef,
}

impl<'a> Context<'a> {
    fn new(subject: &'a Subject<'a>, pins: &'a ArtifactSetRef) -> Result<Self> {
        check_writers(subject)?;
        if !subject.writers.values().any(|w| w.creates) {
            return Err("no constructor".into());
        }
        let object = at(at(subject.payload, EXT), "/object");
        let stored = at(subject.payload, "/objectType");
        let fields = declared_fields(subject, object, stored, true)?;
        Ok(Self {
            fields,
            subject,
            bindings: induction::binding(subject)?,
            pins,
        })
    }

    fn prove(&self, law: &str, raw: &Value, fuel: &mut TurnFuel) -> Result<Value> {
        fuel.charge(STEPS).map_err(|_err| FUEL_ERROR)?;
        let alias = trigger(raw);
        if alias.is_empty() || raw.get("onUnknown").is_some() {
            return Err("expected one closed trigger row".into());
        }
        let target = Program::for_row(
            raw,
            &alias,
            self.subject.name,
            &Shape::new(),
            &self.fields,
            &CoreType::Bool,
        )?;
        target.total_program()?;
        let keys = target.read_fields().collect::<BTreeSet<_>>();
        if keys.is_empty() {
            return Err("the predicate reads no direct fields".into());
        }
        let mut proofs = BTreeMap::new();
        for (id, writer) in &self.subject.writers {
            fuel.charge(STEPS).map_err(|_err| FUEL_ERROR)?;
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
        let (binding, slice) = direct_binding(self.subject.name, site, action)?;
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
        let load = |entry: &Value, expected: &CoreType| {
            Program::for_proposal(
                at(entry, "/rule"),
                &slice,
                &binding,
                &inputs,
                &self.fields,
                expected,
            )
        };
        let mut writes = BTreeMap::new();
        for entry in array(at(action, "/writes")) {
            if at(entry, "/binding").as_str() != Some(binding.name.as_str()) {
                continue;
            }
            let key = at(entry, "/property")
                .as_str()
                .ok_or("unnamed assignment")?;
            if !keys.contains(key) {
                continue;
            }
            limited(entry, &["binding", "objectType", "property", "rule"])?;
            let ty = self.fields.get(key).ok_or("unknown assignment type")?;
            if writes.insert(key.to_owned(), load(entry, ty)?).is_some() {
                return Err(format!("repeated assignment to {key}"));
            }
        }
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
        let guards = array(at(action, "/preconditions"));
        let refusals = if writes.is_empty() {
            Vec::new()
        } else {
            guards
                .iter()
                .take(MAX_RULES)
                .filter_map(|g| load(g, &CoreType::Bool).ok())
                .filter(linear_guard)
                .collect()
        };
        let proposal = Action {
            binding,
            inputs,
            writes,
            refusals,
            lifecycle: None,
        };
        let projected = projection::Projection::new(&row, &proposal)?;
        projection::check_size(&projected.inputs)?;
        let core = condition(&row, std::iter::once(target), target, &projected)?;
        let mut proof =
            induction::certify(law, &core, self.bindings, projected.scale, STEPS, fuel)?;
        if let Some(data) = proof.as_object_mut() {
            data.insert(
                "checkedFields".to_owned(),
                json!(row.keys().collect::<Vec<_>>()),
            );
            data.insert(
                "omittedRefusals".to_owned(),
                json!(guards.len().saturating_sub(projected.refusals.len())),
            );
        }
        Ok(proof)
    }
}

fn linear_guard(guard: &Program) -> bool {
    guard
        .total_program()
        .is_ok_and(|program| linear_block(&program.body))
}

fn linear_block(block: &norn_ir::v2::core::Block) -> bool {
    block.lets.iter().all(|term| {
        if let Op::If {
            then, otherwise, ..
        } = &term.op
        {
            return linear_block(then) && linear_block(otherwise);
        }
        matches!(
            &term.op,
            Op::Read { .. }
                | Op::Param { .. }
                | Op::Const { .. }
                | Op::Bin {
                    fun: BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Ge
                        | BinOp::Gt
                        | BinOp::Le
                        | BinOp::Lt
                        | BinOp::And
                        | BinOp::Or
                        | BinOp::Add
                        | BinOp::Sub,
                    ..
                }
                | Op::Un {
                    fun: UnOp::Neg | UnOp::Not,
                    ..
                }
        )
    })
}

fn direct_binding(
    name: &str,
    site: &Writer<'_>,
    action: &Value,
) -> Result<(ResourceBinding, Vec<SliceDeclaration>)> {
    let bindings: Vec<ResourceBinding> =
        serde_json::from_value(at(action, "/contract/bindings").clone())
            .map_err(|why| why.to_string())?;
    let mut relevant = bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.object_type.0 == name);
    let (index, binding) = relevant.next().ok_or("no direct row binding")?;
    let mut names = BTreeSet::new();
    if relevant.next().is_some()
        || !bindings.iter().all(|b| names.insert(&b.name))
        || binding.mode == BindingMode::Consume
        || site.creates != (binding.mode == BindingMode::Produce)
        || site.updates != (binding.mode == BindingMode::Pin)
        || at(action, "/acceptReceipt/binding").as_str() == Some(binding.name.as_str())
        || array(at(action, "/ownedRows"))
            .iter()
            .any(|entry| at(entry, "/childType").as_str() == Some(name))
    {
        return Err("need an unambiguous direct constructor or update".into());
    }
    let slice: Vec<SliceDeclaration> = action
        .get("slice")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|why| why.to_string())?
        .unwrap_or_default();
    let mut aliases = BTreeSet::new();
    if !slice.iter().all(|s| aliases.insert(&s.name)) {
        return Err("duplicate action slice alias".into());
    }
    if let Some((pos, entry)) = slice
        .iter()
        .enumerate()
        .find(|(_, e)| e.name == binding.name)
    {
        if entry.object_type != binding.object_type
            || entry.optional
            || binding.mode != BindingMode::Pin
        {
            return Err("expected a non-optional pin on the declared type".into());
        }
        if let SliceKey::Link { from, link } = &entry.key {
            let origin = bindings
                .iter()
                .take(index)
                .find(|b| b.name == *from && b.mode != BindingMode::Produce)
                .ok_or("link source must be bound before the target")?;
            if from.is_empty()
                || link.is_empty()
                || !slice.iter().take(pos).any(|s| {
                    s.name == *from
                        && s.object_type == origin.object_type
                        && s.key == SliceKey::TriggerObject
                        && !s.optional
                })
            {
                return Err("expected a direct link from a non-optional trigger".into());
            }
        } else if entry.key != SliceKey::TriggerObject {
            return Err("expected a direct or linked pin".into());
        }
    }
    Ok((binding.clone(), slice))
}

pub(in super::super) fn assess(
    subject: &Subject<'_>,
    pins: &ArtifactSetRef,
    fuel: &mut TurnFuel,
) -> Value {
    let context = Context::new(subject, pins);
    let writers = subject.writers.keys().collect::<Vec<_>>();
    let entries = subject
        .laws
        .iter()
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
        .collect();
    Value::Object(entries)
}
