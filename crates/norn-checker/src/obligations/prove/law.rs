use std::collections::{BTreeMap, BTreeSet};

use norn_core::{AdmittedCore, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Op, Param, ReadPath, RulePayloadV3, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant, ObjectTypeName, SliceKey};
use serde_json::Value as Json;

use super::super::agreement::Solver;
use super::super::solver::{
    CoreProofOutcome, GoalContext, core_program::certify_core, prove_core_program,
};
use super::limits::{UpgradeFields, clear_limits, covers, same_kind};
use crate::ifc::v2::admission::ProgramFacts;
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite};
use crate::v2_ext::{decode, env, laws, payload_json};

#[derive(Clone)]
pub(crate) struct Declaration {
    pub(crate) pointer: String,
    pub(crate) source: Json,
    standalone: bool,
}

pub(crate) fn declarations(
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<(String, String), Option<Declaration>> {
    let mut out = BTreeMap::new();
    for artifact in artifacts {
        let payload = payload_json(artifact);
        let mut insert = |id: &str, declaration| {
            out.entry((artifact.artifact_id.clone(), id.to_owned()))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(declaration));
        };
        for (pointer, source) in laws(&payload) {
            let id = source
                .get("ruleId")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned();
            insert(
                &id,
                Declaration {
                    pointer,
                    source,
                    standalone: false,
                },
            );
        }
        if artifact.kind() == ArtifactKind::Law {
            let id = payload
                .get("id")
                .and_then(Json::as_str)
                .unwrap_or(&artifact.artifact_id)
                .to_owned();
            insert(
                &id,
                Declaration {
                    pointer: "/payload".into(),
                    source: payload,
                    standalone: true,
                },
            );
        }
    }
    out
}

impl Declaration {
    fn rule(&self) -> Option<RulePayloadV3> {
        if !self.standalone {
            return decode(&self.source).ok();
        }
        let source = &self.source;
        if let Some(rule) = source.get("rule") {
            if source.get("response").is_some() || source.get("modality").is_some() {
                return None;
            }
            return decode(rule).ok();
        }
        let modality = source
            .pointer("/modality/kind")
            .or_else(|| source.get("modality"))?
            .as_str()?;
        if !matches!(modality, "always" | "never")
            || source.pointer("/response/kind")?.as_str()? != "predicate"
            || source.get("timing").is_some_and(|v| !v.is_null())
            || source
                .get("exceptions")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        {
            return None;
        }
        let program: CoreProgram =
            serde_json::from_value(source.pointer("/response/expression")?.clone()).ok()?;
        let subject = source.get("subject")?.as_str()?;
        let snapshot = Invariant::snapshot(ObjectTypeName(subject.to_owned()));
        let mut rule = RulePayloadV3 {
            rule_id: source.get("id")?.as_str()?.to_owned(),
            rule_version: norn_ir::v2::core::RuleVersionV3::default(),
            params: program
                .params
                .iter()
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect(),
            output: CoreType::Bool,
            slice: vec![snapshot],
            program,
            bound: None,
            on_unknown: norn_ir::v2::closure::LawPolicy::default(),
        };
        let mut combined = empty_program(&rule);
        let mut result = append(&rule, &mut combined, None)?;
        if modality == "never" {
            result = push(
                &mut combined,
                CoreType::Bool,
                Op::Un {
                    fun: UnOp::Not,
                    arg: result,
                },
            )?;
        }
        if let Some(condition) = source.get("condition").filter(|value| !value.is_null()) {
            rule.program = serde_json::from_value(condition.clone()).ok()?;
            let arg = append(&rule, &mut combined, None)?;
            result = implies(&mut combined, arg, result)?;
        }
        combined.body.result = result;
        rule.program = combined;
        Some(rule)
    }

    pub(super) fn certify(&self, id: &str, solver: &mut dyn Solver) -> Option<LawCertificate> {
        let rule = self.rule()?;
        if id.is_empty() || id != rule.rule_id {
            return None;
        }
        let (core, _) = predicate(&rule, None)?;
        let site = site(id, &core)?;
        certify_core(&core, site, solver)
    }

    fn scope(&self) -> Option<Json> {
        if !self.standalone {
            return None;
        }
        let mut scope = self.source.clone();
        let fields = scope.as_object_mut()?;
        if fields.remove("rule").is_none() {
            fields.remove("response");
            fields.remove("modality");
            fields.remove("condition");
        }
        Some(scope)
    }

    pub(crate) fn implication(
        &self,
        old: &Self,
        fields: &UpgradeFields<'_>,
    ) -> Option<Result<(), BTreeMap<String, String>>> {
        let new_rule = self.rule()?;
        let mut old_rule = old.rule()?;
        if self.scope() != old.scope()
            || new_rule.slice != old_rule.slice
            || new_rule.params != old_rule.params
            || new_rule.rule_id != old_rule.rule_id
            || new_rule.on_unknown.effective() != old_rule.on_unknown.effective()
            || new_rule.bound != old_rule.bound
        {
            return None;
        }
        let new_reads = total_reads(&new_rule)?;
        let old_reads = total_reads(&old_rule)?;
        if without_limits(&new_rule) == without_limits(&old_rule)
            && old_reads.iter().all(|(path, ty)| {
                new_reads.get(path) == Some(ty)
                    || fields
                        .installed(&old_rule, path)
                        .is_some_and(|limit| covers(ty, limit))
            })
        {
            return Some(Ok(()));
        }
        let mut lets = std::mem::take(&mut old_rule.program.body.lets);
        for binding in &mut lets {
            if let Op::Read { path } = &binding.op
                && !new_reads.contains_key(path)
            {
                let installed = fields.installed(&old_rule, path)?;
                let candidate = fields.candidate(&old_rule, path)?;
                if !same_kind(&binding.ty, installed)
                    || !covers(&binding.ty, installed)
                    || !same_kind(&binding.ty, candidate)
                {
                    return None;
                }
                binding.ty = candidate.clone();
            }
        }
        old_rule.program.body.lets = lets;
        let (core, reads) = predicate(&old_rule, Some(&new_rule))?;
        let site = site(&old_rule.rule_id, &core)?;
        let context = GoalContext::for_site(&site, site.semantics_version, site.arithmetic_scale);
        match prove_core_program(&core, &context, &CertBudget::default()) {
            CoreProofOutcome::Proved { certificates } if site.covers(&certificates) => Some(Ok(())),
            CoreProofOutcome::Refuted { model }
                if replay(&new_rule, &reads, &model) == Some(true)
                    && replay(&old_rule, &reads, &model) == Some(false) =>
            {
                let mut assignment = BTreeMap::new();
                for (param, value) in core.program().params.iter().zip(model) {
                    let text = if let Value::Int(n) = value {
                        n.to_string()
                    } else if let Value::Dec(n) = value {
                        n.to_string()
                    } else {
                        return None;
                    };
                    assignment.insert(param.name.clone(), text);
                }
                Some(Err(assignment))
            }
            CoreProofOutcome::Unknown(_)
            | CoreProofOutcome::Proved { .. }
            | CoreProofOutcome::Refuted { .. } => None,
        }
    }
}

fn total_reads(rule: &RulePayloadV3) -> Option<BTreeMap<ReadPath, CoreType>> {
    let facts = ProgramFacts::admit_rule(rule, &env(&rule.slice)).ok()?;
    facts.total().then(|| facts.admitted().read_types().clone())
}

fn without_limits(rule: &RulePayloadV3) -> RulePayloadV3 {
    let mut rule = rule.clone();
    clear_block_limits(&mut rule.program.body);
    for table in rule.program.tables.iter_mut() {
        table.columns.iter_mut().for_each(clear_limits);
        for arm in table.arms.iter_mut() {
            arm.guard.iter_mut().for_each(clear_block_limits);
            clear_block_limits(&mut arm.body);
        }
    }
    rule
}

fn clear_block_limits(block: &mut Block) {
    for binding in &mut block.lets {
        if !matches!(binding.op, Op::ReadSetting { .. }) {
            clear_limits(&mut binding.ty);
        }
        if let Op::If {
            then, otherwise, ..
        } = &mut binding.op
        {
            clear_block_limits(then);
            clear_block_limits(otherwise);
        } else if let Op::Fold { step, .. } | Op::AgreeBy { step, .. } = &mut binding.op {
            clear_block_limits(step);
        }
    }
}

fn site(id: &str, core: &AdmittedCore) -> Option<LawSite> {
    let params = &core.program().params;
    let scale = params.iter().next().map_or(0, |p| {
        if let CoreType::Decimal(d) = &p.ty {
            d.scale
        } else if let CoreType::Quantity(q) = &p.ty {
            q.amount.scale
        } else {
            0
        }
    });
    Some(LawSite {
        law_id: id.to_owned(),
        program_digest: *core.digest(),
        writer_set_digest: norn_canonical::digest_of(
            norn_canonical::HashProfile::Norn1,
            &("all-in-domain-post-states", params),
        )
        .ok()?,
        semantics_version: 3,
        arithmetic_scale: u32::from(scale),
        expected_goals: BTreeSet::new(),
    })
}

type ReadSlots = BTreeMap<ReadPath, ParamId>;

fn empty_program(rule: &RulePayloadV3) -> CoreProgram {
    CoreProgram {
        params: rule.program.params.clone(),
        tables: IdxVec::new(),
        body: Block {
            lets: Vec::new(),
            result: ValueId::from_raw(0),
        },
    }
}

fn implies(program: &mut CoreProgram, arg: ValueId, rhs: ValueId) -> Option<ValueId> {
    let lhs = push(
        program,
        CoreType::Bool,
        Op::Un {
            fun: UnOp::Not,
            arg,
        },
    )?;
    push(
        program,
        CoreType::Bool,
        Op::Bin {
            fun: BinOp::Or,
            lhs,
            rhs,
        },
    )
}

fn predicate(
    rule: &RulePayloadV3,
    premise: Option<&RulePayloadV3>,
) -> Option<(AdmittedCore, ReadSlots)> {
    let mut program = empty_program(rule);
    let mut reads = BTreeMap::new();
    let result = append(rule, &mut program, Some(&mut reads))?;
    program.body.result = if let Some(premise) = premise {
        let arg = append(premise, &mut program, Some(&mut reads))?;
        implies(&mut program, arg, result)?
    } else {
        result
    };
    Some((admit_core(program, &env(&[])).ok()?, reads))
}

fn push(program: &mut CoreProgram, ty: CoreType, op: Op) -> Option<ValueId> {
    let id = ValueId::from_raw(u32::try_from(program.body.lets.len()).ok()?);
    program.body.lets.push(Let { id, ty, op });
    Some(id)
}

fn append(
    rule: &RulePayloadV3,
    program: &mut CoreProgram,
    mut reads: Option<&mut ReadSlots>,
) -> Option<ValueId> {
    if rule.output != CoreType::Bool || total_reads(rule).is_none() {
        return None;
    }
    let mut ids = BTreeMap::new();
    for binding in &rule.program.body.lets {
        let mut op = binding.op.clone();
        if let Op::Read { path } = &op
            && let Some(reads) = reads.as_deref_mut()
        {
            let [entry] = rule.slice.as_slice() else {
                return None;
            };
            if entry.optional
                || entry.key != SliceKey::TriggerObject
                || path.alias != entry.name
                || !path.hops.is_empty()
            {
                return None;
            }
            let param = if let Some(&slot) = reads.get(path) {
                if program.params.get(slot)?.ty != binding.ty {
                    return None;
                }
                slot
            } else {
                let name = format!("{}.{}", path.alias, path.property.0);
                if program.params.iter().any(|p| p.name == name) {
                    return None;
                }
                let slot = program
                    .params
                    .push(Param {
                        name,
                        ty: binding.ty.clone(),
                    })
                    .ok()?;
                reads.insert(path.clone(), slot);
                slot
            };
            op = Op::Param { param };
        } else if let Op::Un { arg, .. } = &mut op {
            *arg = *ids.get(arg)?;
        } else if let Op::Bin { lhs, rhs, .. } = &mut op {
            *lhs = *ids.get(lhs)?;
            *rhs = *ids.get(rhs)?;
        } else if !matches!(op, Op::Param { .. } | Op::Const { .. } | Op::Read { .. }) {
            return None;
        }
        ids.insert(binding.id, push(program, binding.ty.clone(), op)?);
    }
    ids.get(&rule.program.body.result).copied()
}

fn replay(rule: &RulePayloadV3, slots: &ReadSlots, model: &[Value]) -> Option<bool> {
    let facts = ProgramFacts::admit_rule(rule, &env(&rule.slice)).ok()?;
    let core = facts.admitted();
    let mut reads = BTreeMap::new();
    for path in core.read_types().keys() {
        let index = usize::try_from(slots.get(path)?.raw()).ok()?;
        reads.insert(path.clone(), model.get(index)?.clone());
    }
    let inputs =
        ValidatedInputs::new(core, model.get(..rule.params.len())?.to_vec(), reads).ok()?;
    let EvalExit::Value(Value::Bool(result)) = eval(core, &inputs).ok()?.exit else {
        return None;
    };
    Some(result)
}
