use std::collections::{BTreeMap, BTreeSet};

use norn_core::{
    Abs, AdmittedCore, CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval,
};
use norn_ir::Keyed as _;
use norn_ir::PropertyId;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, Let, Literal, Op, Param, ReadPath, RulePayloadV3, UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::CoreType;

use super::super::solver::core_program::sample;
use crate::ifc::v2::admission::ProgramFacts;
use crate::v2_ext::env;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Slot {
    Input(String),
    Before(PropertyId),
    After(PropertyId),
    Row(ReadPath),
}

impl Slot {
    fn name(&self) -> String {
        match self {
            Self::Input(name) => name.clone(),
            Self::Before(property) => format!("before.{}", property.0),
            Self::After(property) => format!("after.{}", property.0),
            Self::Row(path) => {
                let mut name = path.alias.clone();
                for hop in &path.hops {
                    name.push('.');
                    name.push_str(&hop.0);
                }
                name.push('.');
                name.push_str(&path.property.0);
                name
            }
        }
    }
}

pub(super) type Resolve<'r> = &'r dyn Fn(&ReadPath) -> Option<Slot>;
pub(super) type Slots = BTreeMap<Slot, ParamId>;

#[derive(Clone, Default)]
pub(super) struct Weave {
    params: IdxVec<ParamId, Param>,
    lets: Vec<Let>,
    slots: BTreeMap<Slot, (ParamId, ValueId)>,
    next: u32,
}

impl Weave {
    fn fresh(&mut self) -> Option<ValueId> {
        let id = ValueId::from_raw(self.next);
        self.next = self.next.checked_add(1)?;
        Some(id)
    }

    pub(super) fn push(&mut self, ty: CoreType, op: Op) -> Option<ValueId> {
        let id = self.fresh()?;
        self.lets.push(Let { id, ty, op });
        Some(id)
    }

    pub(super) fn slot(&mut self, slot: &Slot, ty: &CoreType) -> Option<ValueId> {
        if let Some(&(param, value)) = self.slots.get(slot) {
            return (self.params.get(param)?.ty == *ty).then_some(value);
        }
        let name = slot.name();
        if self.params.iter().any(|param| param.name == name) {
            return None;
        }
        let param = self
            .params
            .push(Param {
                name,
                ty: ty.clone(),
            })
            .ok()?;
        let value = self.push(ty.clone(), Op::Param { param })?;
        self.slots.insert(slot.clone(), (param, value));
        Some(value)
    }

    pub(super) fn inputs(&mut self, program: &CoreProgram) -> Option<()> {
        for param in program.params.iter() {
            self.slot(&Slot::Input(param.name.clone()), &param.ty)?;
        }
        Some(())
    }

    pub(super) fn label(&mut self, label: &str) -> Option<ValueId> {
        self.push(
            CoreType::Enum {
                values: BTreeSet::from([label.to_owned()]),
            },
            Op::Const {
                value: Literal::Enum(label.to_owned()),
            },
        )
    }

    pub(super) fn not(&mut self, arg: ValueId) -> Option<ValueId> {
        self.push(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::Not,
                arg,
            },
        )
    }

    pub(super) fn bin(&mut self, fun: BinOp, lhs: ValueId, rhs: ValueId) -> Option<ValueId> {
        self.push(CoreType::Bool, Op::Bin { fun, lhs, rhs })
    }

    pub(super) fn implies(&mut self, premise: ValueId, goal: ValueId) -> Option<ValueId> {
        let lhs = self.not(premise)?;
        self.bin(BinOp::Or, lhs, goal)
    }

    pub(super) fn rule(
        &mut self,
        rule: &RulePayloadV3,
        resolve: Option<Resolve<'_>>,
    ) -> Option<ValueId> {
        let mut ids = BTreeMap::new();
        for binding in &rule.program.body.lets {
            let value =
                match self.operation(&binding.op, &rule.program, &binding.ty, resolve, &mut ids)? {
                    Woven::Value(value) => value,
                    Woven::Op(op) => self.push(binding.ty.clone(), op)?,
                };
            ids.insert(binding.id, value);
        }
        ids.get(&rule.program.body.result).copied()
    }

    fn block(
        &mut self,
        block: &Block,
        program: &CoreProgram,
        resolve: Option<Resolve<'_>>,
        ids: &mut BTreeMap<ValueId, ValueId>,
    ) -> Option<Block> {
        let mut lets = Vec::with_capacity(block.lets.len());
        for binding in &block.lets {
            let value = match self.operation(&binding.op, program, &binding.ty, resolve, ids)? {
                Woven::Value(value) => value,
                Woven::Op(op) => {
                    let id = self.fresh()?;
                    lets.push(Let {
                        id,
                        ty: binding.ty.clone(),
                        op,
                    });
                    id
                }
            };
            ids.insert(binding.id, value);
        }
        Some(Block {
            lets,
            result: *ids.get(&block.result)?,
        })
    }

    fn operation(
        &mut self,
        op: &Op,
        program: &CoreProgram,
        ty: &CoreType,
        resolve: Option<Resolve<'_>>,
        ids: &mut BTreeMap<ValueId, ValueId>,
    ) -> Option<Woven> {
        if let Op::Param { param } = op {
            let source = program.params.get(*param)?;
            return self
                .slot(&Slot::Input(source.name.clone()), ty)
                .map(Woven::Value);
        }
        if let Op::Read { path } = op {
            return match resolve {
                Some(resolve) => self.slot(&resolve(path)?, ty).map(Woven::Value),
                None => Some(Woven::Op(op.clone())),
            };
        }
        let mut op = op.clone();
        if let Op::Un { arg, .. } = &mut op {
            *arg = *ids.get(arg)?;
        } else if let Op::Declassify { value, .. } | Op::Endorse { value, .. } = &mut op {
            *value = *ids.get(value)?;
        } else if let Op::Bin { lhs, rhs, .. } = &mut op {
            *lhs = *ids.get(lhs)?;
            *rhs = *ids.get(rhs)?;
        } else if let Op::If {
            cond,
            then,
            otherwise,
        } = &mut op
        {
            *cond = *ids.get(cond)?;
            *then = self.block(then, program, resolve, ids)?;
            *otherwise = self.block(otherwise, program, resolve, ids)?;
        } else if !matches!(op, Op::Const { .. }) {
            return None;
        }
        Some(Woven::Op(op))
    }

    pub(super) fn program(self, result: ValueId) -> CoreProgram {
        CoreProgram {
            params: self.params,
            tables: IdxVec::new(),
            body: Block {
                lets: self.lets,
                result,
            },
        }
    }

    pub(super) fn admit(self, result: ValueId, budget: u64) -> Option<(AdmittedCore, Slots)> {
        let slots = self
            .slots
            .iter()
            .map(|(slot, (param, _))| (slot.clone(), *param))
            .collect();
        let env = CoreEnv { budget, ..env(&[]) };
        Some((admit_core(self.program(result), &env).ok()?, slots))
    }
}

enum Woven {
    Value(ValueId),
    Op(Op),
}

fn any_member(domain: &Abs) -> Option<Value> {
    Some(match domain {
        Abs::Bool => Value::Bool(false),
        Abs::Int { lo, .. } => Value::Int(*lo),
        Abs::Dec { scale, lo, .. } => Value::Dec(Dec::new(*lo, *scale)?),
        Abs::Currency => Value::Text((*norn_ir::ISO_4217.first()?).to_owned()),
        Abs::Text { .. } => Value::Text(String::new()),
        Abs::Enum(values) => Value::Text(values.first()?.clone()),
        Abs::Instant => Value::Instant(0),
        Abs::Date { lo, .. } => Value::Date(*lo),
        Abs::Duration => Value::Duration(0),
        Abs::Opt { may_none: true, .. } => Value::None,
        Abs::Opt { inner, .. } => Value::Some(Box::new(any_member(inner)?)),
        Abs::List { .. } => Value::List(Vec::new()),
        Abs::Record(members) => Value::Record(
            members
                .iter()
                .map(|(name, member)| Some((name.clone(), any_member(member)?)))
                .all_keyed()?,
        ),
        Abs::Json => Value::Json("null".to_owned()),
    })
}

pub(super) fn evaluate(
    rule: &RulePayloadV3,
    resolve: Resolve<'_>,
    slots: &Slots,
    model: &[Value],
) -> Option<Value> {
    let value = |slot: &Slot, ty: &CoreType| {
        let Some(param) = slots.get(slot) else {
            return sample(ty);
        };
        model.get(usize::try_from(param.raw()).ok()?).cloned()
    };
    let facts = ProgramFacts::admit_rule(rule, &env(&rule.slice)).ok()?;
    let core = facts.admitted();
    let used = rule.program.used_params();
    let params = rule
        .program
        .params
        .iter()
        .map(|param| {
            if used.contains(param.name.as_str()) {
                value(&Slot::Input(param.name.clone()), &param.ty)
            } else {
                any_member(&Abs::of(&param.ty).ok()?)
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        reads.insert(path.clone(), value(&resolve(path)?, ty)?);
    }
    let inputs = ValidatedInputs::new(core, params, reads).ok()?;
    if let EvalExit::Value(value) = eval(core, &inputs).ok()?.exit {
        Some(value)
    } else {
        None
    }
}

pub(super) fn text(value: &Value) -> Option<String> {
    if let Value::Bool(flag) = value {
        Some(flag.to_string())
    } else if let Value::Int(number) = value {
        Some(number.to_string())
    } else if let Value::Dec(number) = value {
        Some(number.to_string())
    } else if let Value::Text(label) = value {
        Some(label.clone())
    } else if let Value::Date(date) = value {
        Some(date.to_string())
    } else {
        None
    }
}
