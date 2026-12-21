mod optional;

use optional::Operand;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, AdmittedCore, Totality, admit_core};
use norn_ir::v2::{
    core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, UnOp},
    idx::{Idx, IdxVec, ParamId, ValueId},
    ty::CoreType,
};

use super::super::program::{ReadConversion, classify_read, touches_disallowed_presence};
use super::{Program, Result, Shape, projection::Projection};
use crate::v2_ext::env;

pub(super) const MAX_BINDINGS: u32 = 192;
const MAX_DEPTH: usize = 64;
#[derive(Clone)]
struct Slot {
    value: Operand,
    range: Abs,
    ty: CoreType,
}

impl Slot {
    fn substitute(&self, ty: &CoreType) -> Result<Operand> {
        if !exact_type(ty.non_optional())
            || !crate::ifc::v2::admission::within(&self.range, &Abs::of(ty)?)
        {
            return Err("incompatible writer substitution".into());
        }
        Ok(self.value)
    }

    fn substitute_row(&self, ty: &CoreType, conversion: Option<ReadConversion>) -> Result<Operand> {
        match conversion {
            None | Some(ReadConversion::Exact) => {
                if Abs::of(&self.ty)? != Abs::of(ty)? {
                    return Err("incompatible writer substitution".into());
                }
                self.substitute(ty)
            }
            Some(ReadConversion::Narrowed) => {
                if !exact_type(ty.non_optional())
                    || !exact_type(self.ty.non_optional())
                    || classify_read(&self.ty, ty, false)? != ReadConversion::Narrowed
                    || !crate::ifc::v2::admission::within(&self.range, &Abs::of(ty)?)
                {
                    return Err("incompatible narrowed row substitution".into());
                }
                Ok(self.value)
            }
            Some(ReadConversion::PresenceOnly) => {
                let Operand::Optional { present, .. } = self.value else {
                    return Err("expected optional row for a presence check".into());
                };
                if !matches!(&self.range, Abs::Opt { .. })
                    || !crate::ifc::v2::admission::within(&self.range, &Abs::of(&self.ty)?)
                    || classify_read(&self.ty, ty, true)? != ReadConversion::PresenceOnly
                {
                    return Err("incompatible presence-only row substitution".into());
                }
                Ok(Operand::Presence(present))
            }
            Some(ReadConversion::AlwaysPresent) => {
                if !matches!(self.value, Operand::Scalar(_))
                    || matches!(&self.range, Abs::Opt { .. })
                    || !crate::ifc::v2::admission::within(&self.range, &Abs::of(&self.ty)?)
                    || classify_read(&self.ty, ty, true)? != ReadConversion::AlwaysPresent
                {
                    return Err("incompatible required row for a presence check".into());
                }
                Ok(Operand::AlwaysPresent)
            }
        }
    }
}

type Slots = BTreeMap<String, Slot>;
type Scope<'a> = BTreeMap<ValueId, (Operand, &'a CoreType)>;

pub(super) fn exact_type(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Date
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
    ) || ty
        .decimal_parts()
        .is_some_and(|(dec, _)| dec.rounding.is_none())
}

struct Bindings<'a> {
    rule: &'a Program,
    program: &'a CoreProgram,
    row: &'a Slots,
    input: &'a Slots,
    allow_read_conversions: bool,
}

#[derive(Default)]
struct Formula {
    bounds: Vec<ValueId>,
    assignments: Vec<ValueId>,
    params: IdxVec<ParamId, Param>,
    allocated: u32,
    terms: Vec<Let>,
}

impl Formula {
    fn alloc(&mut self) -> Result<ValueId> {
        if self.allocated >= MAX_BINDINGS {
            return Err("writer condition exceeds the binding limit".into());
        }
        let id = ValueId::from_raw(self.allocated);
        self.allocated = self.allocated.saturating_add(1);
        Ok(id)
    }

    fn bind(&mut self, ty: CoreType, op: Op) -> Result<ValueId> {
        let id = self.alloc()?;
        self.terms.push(Let { id, ty, op });
        Ok(id)
    }

    fn bind_local(&mut self, local: &mut Vec<Let>, ty: CoreType, op: Op) -> Result<ValueId> {
        let id = self.alloc()?;
        local.push(Let { id, ty, op });
        Ok(id)
    }

    fn parameter(&mut self, ty: &CoreType) -> Result<Op> {
        let param = self
            .params
            .push(Param {
                name: format!("v{}", self.params.len()),
                ty: ty.clone(),
            })
            .map_err(|why| why.to_string())?;
        Ok(Op::Param { param })
    }

    fn input(&mut self, ty: &CoreType) -> Result<ValueId> {
        let op = self.parameter(ty)?;
        self.bind(ty.clone(), op)
    }

    fn variables(&mut self, fields: &Shape) -> Result<Slots> {
        let mut slots = Slots::new();
        for (key, ty) in fields {
            let value = if let CoreType::Option { inner } = ty {
                if !exact_type(inner) {
                    return Err("unsupported optional writer field".into());
                }
                Operand::Optional {
                    present: self.input(&CoreType::Bool)?,
                    payload: self.input(inner)?,
                }
            } else {
                Operand::Scalar(self.input(ty)?)
            };
            slots.insert(
                key.clone(),
                Slot {
                    value,
                    range: Abs::of(ty)?,
                    ty: ty.clone(),
                },
            );
        }
        Ok(slots)
    }

    fn lower_block(
        &mut self,
        block: &Block,
        bindings: &Bindings<'_>,
        outer: &Scope<'_>,
        outer_presence: &BTreeSet<ValueId>,
        depth: usize,
    ) -> Result<(Vec<Let>, Operand)> {
        if depth > MAX_DEPTH {
            return Err("writer condition exceeds the nesting limit".into());
        }
        let mut mapped = outer.clone();
        let mut presence_only = outer_presence.clone();
        let mut lets = Vec::new();
        for term in &block.lets {
            if touches_disallowed_presence(&term.op, &presence_only) {
                return Err("presence-only read only supports presence checks".into());
            }
            let value = if let Op::Read { path } = &term.op {
                if !path.hops.is_empty() {
                    return Err("writer condition needs direct field reads".into());
                }
                if let Some(input) = bindings.rule.peer_input(path) {
                    let slot = bindings.input.get(input).ok_or("missing peer field")?;
                    slot.substitute(&term.ty)?
                } else {
                    let slot = bindings
                        .row
                        .get(path.property.as_str())
                        .ok_or("row read before initialization")?;
                    let conversion = bindings.rule.read_conversion(path);
                    if conversion.is_some() && !bindings.allow_read_conversions {
                        return Err("inherited read conversion is not allowed here".into());
                    }
                    if matches!(
                        conversion,
                        Some(ReadConversion::PresenceOnly | ReadConversion::AlwaysPresent)
                    ) {
                        presence_only.insert(term.id);
                    }
                    slot.substitute_row(&term.ty, conversion)?
                }
            } else if let Op::Param { param } = &term.op {
                let key = bindings
                    .program
                    .params
                    .get(*param)
                    .ok_or("unknown parameter")?;
                let slot = bindings.input.get(&key.name).ok_or("missing proof input")?;
                slot.substitute(&term.ty)?
            } else if let Some(value) = self.option_op(term, &mapped, &mut lets)? {
                value
            } else {
                if !exact_type(&term.ty) {
                    return Err("unsupported binding type in writer condition".into());
                }
                let op = self.lower_op(&term.op, bindings, &mapped, &presence_only, depth)?;
                Operand::Scalar(self.bind_local(&mut lets, term.ty.clone(), op)?)
            };
            if mapped.insert(term.id, (value, &term.ty)).is_some() {
                return Err("duplicate proof binding".into());
            }
        }
        if presence_only.contains(&block.result) {
            return Err("presence-only read cannot escape a block".into());
        }
        let result = mapped
            .get(&block.result)
            .map(|(operand, _)| *operand)
            .ok_or("missing proof result")?;
        Ok((lets, result))
    }

    fn lower_op(
        &mut self,
        op: &Op,
        bindings: &Bindings<'_>,
        mapped: &Scope<'_>,
        presence_only: &BTreeSet<ValueId>,
        depth: usize,
    ) -> Result<Op> {
        let resolve = |key: &ValueId| -> Result<ValueId> {
            let (operand, _) = mapped.get(key).ok_or("unbound proof operand")?;
            operand.scalar()
        };
        if let Op::Bin { fun, lhs, rhs } = op {
            Ok(Op::Bin {
                fun: *fun,
                lhs: resolve(lhs)?,
                rhs: resolve(rhs)?,
            })
        } else if let Op::Un { fun, arg } = op {
            Ok(Op::Un {
                fun: *fun,
                arg: resolve(arg)?,
            })
        } else if matches!(op, Op::Const { .. }) {
            Ok(op.clone())
        } else if let Op::If {
            cond,
            then,
            otherwise,
        } = op
        {
            let next = depth
                .checked_add(1)
                .ok_or("writer condition exceeds the nesting limit")?;
            let cond = resolve(cond)?;
            let mut arm = |source: &Block| -> Result<Block> {
                let (lets, result) =
                    self.lower_block(source, bindings, mapped, presence_only, next)?;
                Ok(Block {
                    lets,
                    result: result.scalar()?,
                })
            };
            let then = arm(then)?;
            let otherwise = arm(otherwise)?;
            Ok(Op::If {
                cond,
                then,
                otherwise,
            })
        } else {
            Err("unsupported operation in writer condition".into())
        }
    }

    fn append(
        &mut self,
        rule: &Program,
        row: &Slots,
        input: &Slots,
        allow_read_conversions: bool,
    ) -> Result<Operand> {
        if !allow_read_conversions && rule.has_read_conversions() {
            return Err("inherited read conversions are restricted to row laws".into());
        }
        let program = rule.total_program()?;
        let bindings = Bindings {
            rule,
            program,
            row,
            input,
            allow_read_conversions,
        };
        let (lets, result) =
            self.lower_block(&program.body, &bindings, &Scope::new(), &BTreeSet::new(), 0)?;
        self.terms.extend(lets);
        Ok(result)
    }

    fn check_assignment(&mut self, value: ValueId, target: &CoreType) -> Result<()> {
        let (lo, hi) = if let CoreType::Int(bounds) = target {
            (Literal::Int(bounds.lo), Literal::Int(bounds.hi))
        } else if let Some((bounds, _)) = target.decimal_parts()
            && bounds.rounding.is_none()
            && bounds.scale <= 18
        {
            (
                Literal::Decimal(bounds.lo.clone()),
                Literal::Decimal(bounds.hi.clone()),
            )
        } else {
            return Err("unsupported write range".into());
        };
        for (fun, bound) in [(BinOp::Ge, lo), (BinOp::Le, hi)] {
            let rhs = self.bind(target.clone(), Op::Const { value: bound })?;
            let test = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun,
                    lhs: value,
                    rhs,
                },
            )?;
            self.bounds.push(test);
        }
        Ok(())
    }

    fn assignment(&mut self, rule: &Program, value: Operand, target: &CoreType) -> Result<Slot> {
        let mut range = rule.range().clone();
        if let (CoreType::Option { inner }, Operand::Scalar(payload)) = (target, value) {
            let declared = Abs::of(inner)?;
            let payload = if crate::ifc::v2::admission::within(&range, &declared) {
                payload
            } else {
                self.check_assignment(payload, inner)?;
                let stored = self.input(inner)?;
                let equality = self.bind(
                    CoreType::Bool,
                    Op::Bin {
                        fun: BinOp::Eq,
                        lhs: stored,
                        rhs: payload,
                    },
                )?;
                self.assignments.push(equality);
                range = declared;
                stored
            };
            let present = self.bind(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(true),
                },
            )?;
            return Ok(Slot {
                value: Operand::Optional { present, payload },
                range: Abs::Opt {
                    may_none: false,
                    inner: Box::new(range),
                },
                ty: target.clone(),
            });
        }
        let declared = Abs::of(target)?;
        if !crate::ifc::v2::admission::within(&range, &declared) {
            self.check_assignment(value.scalar()?, target)?;
            range = declared;
        }
        Ok(Slot {
            value,
            range,
            ty: target.clone(),
        })
    }

    fn not(&mut self, arg: ValueId) -> Result<ValueId> {
        self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::Not,
                arg,
            },
        )
    }

    fn assuming(&mut self, hypotheses: Vec<ValueId>, mut result: ValueId) -> Result<ValueId> {
        for hypothesis in hypotheses {
            let lhs = self.not(hypothesis)?;
            result = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::Or,
                    lhs,
                    rhs: result,
                },
            )?;
        }
        Ok(result)
    }

    fn imply(mut self, hypotheses: Vec<ValueId>, mut result: ValueId) -> Result<AdmittedCore> {
        let assignments = std::mem::take(&mut self.assignments);
        result = self.assuming(assignments, result)?;
        for lhs in std::mem::take(&mut self.bounds) {
            result = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::And,
                    lhs,
                    rhs: result,
                },
            )?;
        }
        result = self.assuming(hypotheses, result)?;
        let program = CoreProgram {
            params: self.params,
            tables: IdxVec::new(),
            body: Block {
                lets: self.terms,
                result,
            },
        };
        let core = admit_core(program, &env(&[])).map_err(|why| why.to_string())?;
        if core.totality() != Totality::Total {
            return Err("writer condition may trap".into());
        }
        Ok(core)
    }
}

pub(super) fn condition<'a>(
    shape: &Shape,
    laws: impl Iterator<Item = &'a Program>,
    target: &Program,
    action: &Projection<'_>,
) -> Result<AdmittedCore> {
    build(shape, laws, Some(target), action)
}

pub(super) fn storage_condition(shape: &Shape, action: &Projection<'_>) -> Result<AdmittedCore> {
    build(shape, std::iter::empty(), None, action)
}

pub(super) fn proposal_condition(
    shape: &Shape,
    target: &Program,
    action: &Projection<'_>,
) -> Result<AdmittedCore> {
    condition(shape, std::iter::once(target), target, action)
}

fn build<'a>(
    shape: &Shape,
    laws: impl Iterator<Item = &'a Program>,
    target: Option<&Program>,
    action: &Projection<'_>,
) -> Result<AdmittedCore> {
    let mut formula = Formula::default();
    let mut hypotheses = Vec::new();
    let empty = Slots::new();
    let before = if action.creates {
        Slots::new()
    } else {
        let row = formula.variables(shape)?;
        for law in laws {
            hypotheses.push(formula.append(law, &row, &empty, true)?.scalar()?);
        }
        row
    };
    let input = formula.variables(&action.inputs)?;
    for &(_, refusal) in &action.refusals {
        let guard = formula.append(refusal, &before, &input, false)?.scalar()?;
        hypotheses.push(formula.not(guard)?);
    }
    let mut after = before.clone();
    for (&field, &rule) in &action.writes {
        let value = formula.append(rule, &before, &input, false)?;
        let declared = shape
            .get(field)
            .ok_or("write target is outside the projected row")?;
        let slot = formula.assignment(rule, value, declared)?;
        after.insert(field.to_owned(), slot);
    }
    if after.keys().ne(shape.keys()) {
        return Err("constructor leaves a field uninitialized".into());
    }
    let result = match target {
        Some(law) => formula.append(law, &after, &empty, true)?.scalar()?,
        None if !formula.bounds.is_empty() => formula.bind(
            CoreType::Bool,
            Op::Const {
                value: Literal::Bool(true),
            },
        )?,
        None => return Err("no storage bound to prove".to_owned()),
    };
    formula.imply(hypotheses, result)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_core::{Abs, Totality};
    use norn_ir::DecimalLiteral;
    use norn_ir::v2::core::Literal;
    use norn_ir::v2::idx::{Idx, ValueId};
    use norn_ir::v2::ty::{CoreType, DecimalTy, widest_decimal};
    use serde_json::{Value, json};

    use super::{
        Operand, Program, Projection, ReadConversion, Result, Shape, Slot, condition,
        proposal_condition,
    };

    fn opt(inner: CoreType) -> CoreType {
        CoreType::Option {
            inner: Box::new(inner),
        }
    }

    fn dec(scale: u8, lo: &str, hi: &str) -> CoreType {
        CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: DecimalLiteral(lo.to_owned()),
            hi: DecimalLiteral(hi.to_owned()),
            rounding: None,
        }))
    }

    fn write_const(id: &str, target: &CoreType, ty: &CoreType, literal: &Literal) -> Value {
        json!({
            "ruleId": id,
            "ruleVersion": "3",
            "params": {},
            "output": target,
            "slice": [],
            "program": {
                "params": [],
                "body": {
                    "lets": [{"id": 0, "ty": ty, "op": {"kind": "const", "value": literal}}],
                    "result": 0
                }
            }
        })
    }

    #[test]
    fn narrower_inherited_quantity_is_admitted_only_for_laws() -> Result<()> {
        let wide_dec = CoreType::Decimal(Box::new(widest_decimal(6)));
        let qty_ty = dec(6, "0.000000", "100.000000");
        let qty_shape = Shape::from([("quantity".to_owned(), qty_ty.clone())]);
        let non_neg_raw = json!({
            "ruleId": "non_negative_quantity",
            "ruleVersion": "3",
            "params": {},
            "output": CoreType::Bool,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": "core.Resource"}],
            "program": {
                "params": [],
                "body": {
                    "lets": [
                        {"id": 0, "ty": wide_dec, "op": {"kind": "read", "path": {"alias": "self", "property": "quantity"}}},
                        {"id": 1, "ty": wide_dec, "op": {"kind": "const", "value": Literal::Decimal(DecimalLiteral("0".to_owned()))}},
                        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
                    ],
                    "result": 2
                }
            }
        });
        let non_neg = Program::for_inherited(&non_neg_raw, "self", "core.Resource", &qty_shape)?;
        let qty_inputs = Shape::from([("quantity".to_owned(), qty_ty.clone())]);
        let qty_write_raw = json!({
            "ruleId": "w.qty",
            "ruleVersion": "3",
            "params": {"quantity": qty_ty},
            "output": qty_ty,
            "slice": [],
            "program": {
                "params": [{"name": "quantity", "ty": qty_ty}],
                "body": {
                    "lets": [{"id": 0, "ty": qty_ty, "op": {"kind": "param", "param": 0}}],
                    "result": 0
                }
            }
        });
        let qty_write = Program::for_write(
            &qty_write_raw,
            "asset",
            "synth.Asset",
            &qty_inputs,
            &qty_shape,
            &qty_ty,
        )?;
        let qty_proj = Projection {
            creates: false,
            inputs: qty_inputs,
            refusals: Vec::new(),
            writes: BTreeMap::from([("quantity", &qty_write)]),
            scale: 6,
        };
        let qty_core = proposal_condition(&qty_shape, &non_neg, &qty_proj)?;
        assert_eq!(qty_core.totality(), Totality::Total);
        assert!(
            Program::for_row(
                &non_neg_raw,
                "self",
                "core.Resource",
                &Shape::new(),
                &qty_shape,
                &CoreType::Bool
            )
            .is_err()
        );
        let full = condition(&qty_shape, std::iter::once(&non_neg), &non_neg, &qty_proj)?;
        assert_eq!(full.totality(), Totality::Total);
        let invalid = Projection {
            refusals: vec![(0, &non_neg)],
            ..qty_proj
        };
        assert!(condition(&qty_shape, std::iter::once(&non_neg), &non_neg, &invalid).is_err());
        Ok(())
    }

    fn single_measure_fixture() -> Result<(Shape, Program)> {
        let unit_ty = opt(CoreType::Text { max_bytes: 16 });
        let cur_ty = opt(CoreType::Currency);
        let measure_shape = Shape::from([
            ("unit".to_owned(), unit_ty),
            ("currency".to_owned(), cur_ty),
        ]);
        let single_raw = json!({
            "ruleId": "single_measure",
            "ruleVersion": "3",
            "params": {},
            "output": CoreType::Bool,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": "core.Resource"}],
            "program": {
                "params": [],
                "body": {
                    "lets": [
                        {"id": 0, "ty": opt(CoreType::Text { max_bytes: 256 }), "op": {"kind": "read", "path": {"alias": "self", "property": "unit"}}},
                        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}},
                        {"id": 2, "ty": opt(CoreType::Text { max_bytes: 560 }), "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                        {"id": 3, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 2}},
                        {"id": 4, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 1}},
                        {"id": 5, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 3}},
                        {"id": 6, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 1, "rhs": 5}},
                        {"id": 7, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 4, "rhs": 3}},
                        {"id": 8, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "or", "lhs": 6, "rhs": 7}}
                    ],
                    "result": 8
                }
            }
        });
        let single = Program::for_inherited(&single_raw, "self", "core.Resource", &measure_shape)?;
        Ok((measure_shape, single))
    }

    fn asset_write_const(
        id: &str,
        shape: &Shape,
        target: &CoreType,
        ty: &CoreType,
        literal: &Literal,
    ) -> Result<Program> {
        let empty = Shape::new();
        Program::for_write(
            &write_const(id, target, ty, literal),
            "asset",
            "synth.Asset",
            &empty,
            shape,
            target,
        )
    }

    #[test]
    fn currency_presence_substitution_is_restricted_to_inherited_laws() -> Result<()> {
        let (measure_shape, single) = single_measure_fixture()?;
        let unit_ty = opt(CoreType::Text { max_bytes: 16 });
        let cur_ty = opt(CoreType::Currency);

        let w_unit_g = asset_write_const(
            "w.unit_g",
            &measure_shape,
            &unit_ty,
            &CoreType::Text { max_bytes: 16 },
            &Literal::Text("g".to_owned()),
        )?;
        let w_cur_none = asset_write_const(
            "w.cur_none",
            &measure_shape,
            &cur_ty,
            &cur_ty,
            &Literal::None,
        )?;
        let create_proj = Projection {
            creates: true,
            inputs: Shape::new(),
            refusals: Vec::new(),
            writes: BTreeMap::from([("unit", &w_unit_g), ("currency", &w_cur_none)]),
            scale: 0,
        };
        let create_core = proposal_condition(&measure_shape, &single, &create_proj)?;
        assert_eq!(create_core.totality(), Totality::Total);

        let w_unit_none = asset_write_const(
            "w.unit_none",
            &measure_shape,
            &unit_ty,
            &unit_ty,
            &Literal::None,
        )?;
        let w_cur_usd = asset_write_const(
            "w.cur_usd",
            &measure_shape,
            &cur_ty,
            &CoreType::Currency,
            &Literal::Text("USD".to_owned()),
        )?;
        let update_proj = Projection {
            creates: false,
            inputs: Shape::new(),
            refusals: Vec::new(),
            writes: BTreeMap::from([("unit", &w_unit_none), ("currency", &w_cur_usd)]),
            scale: 0,
        };
        let update_core = proposal_condition(&measure_shape, &single, &update_proj)?;
        assert_eq!(update_core.totality(), Totality::Total);
        let full = condition(
            &measure_shape,
            std::iter::once(&single),
            &single,
            &update_proj,
        )?;
        assert_eq!(full.totality(), Totality::Total);
        let invalid = Projection {
            refusals: vec![(0, &single)],
            ..update_proj
        };
        assert!(condition(&measure_shape, std::iter::once(&single), &single, &invalid).is_err());
        Ok(())
    }

    #[test]
    fn proposal_condition_rejects_widened_param_refusal() -> Result<()> {
        let (measure_shape, single) = single_measure_fixture()?;
        let cur_ty = opt(CoreType::Currency);
        let wide_opt_text = opt(CoreType::Text { max_bytes: 560 });
        let guard_raw = json!({
            "ruleId": "g.cur",
            "ruleVersion": "3",
            "params": {"cur": wide_opt_text},
            "output": CoreType::Bool,
            "slice": [],
            "program": {
                "params": [{"name": "cur", "ty": wide_opt_text}],
                "body": {
                    "lets": [
                        {"id": 0, "ty": wide_opt_text, "op": {"kind": "param", "param": 0}},
                        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}}
                    ],
                    "result": 1
                }
            }
        });
        let guard = Program::for_row(
            &guard_raw,
            "asset",
            "synth.Asset",
            &Shape::from([("cur".to_owned(), wide_opt_text)]),
            &measure_shape,
            &CoreType::Bool,
        )?;
        let widened_param_proj = Projection {
            creates: false,
            inputs: Shape::from([("cur".to_owned(), cur_ty)]),
            refusals: vec![(0, &guard)],
            writes: BTreeMap::new(),
            scale: 0,
        };
        assert!(proposal_condition(&measure_shape, &single, &widened_param_proj).is_err());
        Ok(())
    }

    #[test]
    fn slot_substitution_enforces_presence_boundaries() -> Result<()> {
        let opt_val = Operand::Optional {
            present: ValueId::from_raw(0),
            payload: ValueId::from_raw(1),
        };
        let cur_slot = Slot {
            value: opt_val,
            range: Abs::of(&opt(CoreType::Currency))?,
            ty: opt(CoreType::Currency),
        };
        assert!(
            cur_slot
                .substitute(&opt(CoreType::Text { max_bytes: 560 }))
                .is_err()
        );
        assert!(
            cur_slot
                .substitute_row(&opt(CoreType::Text { max_bytes: 560 }), None)
                .is_err()
        );
        assert!(
            cur_slot
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 2 }),
                    Some(ReadConversion::PresenceOnly),
                )
                .is_err()
        );
        assert!(
            cur_slot
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 3 }),
                    Some(ReadConversion::PresenceOnly),
                )
                .is_ok()
        );

        let scalar_cur = Slot {
            value: Operand::Scalar(ValueId::from_raw(0)),
            range: Abs::Currency,
            ty: CoreType::Currency,
        };
        assert!(
            scalar_cur
                .substitute_row(
                    &CoreType::Text { max_bytes: 560 },
                    Some(ReadConversion::PresenceOnly),
                )
                .is_err()
        );
        assert!(
            scalar_cur
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 560 }),
                    Some(ReadConversion::PresenceOnly),
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn inherited_presence_carries_no_extractable_payload() -> Result<()> {
        let text = opt(CoreType::Text { max_bytes: 3 });
        let stored = CoreType::Enum {
            values: ["USD".to_owned()].into_iter().collect(),
        };
        let id = ValueId::from_raw(1);
        let required = Slot {
            value: Operand::Scalar(id),
            range: Abs::of(&stored)?,
            ty: stored.clone(),
        };
        let optional = Slot {
            value: Operand::Optional {
                present: id,
                payload: ValueId::from_raw(2),
            },
            range: Abs::of(&opt(stored.clone()))?,
            ty: opt(stored),
        };
        let constant = Some(ReadConversion::AlwaysPresent);
        let presence = Some(ReadConversion::PresenceOnly);
        assert!(matches!(
            required.substitute_row(&text, constant)?,
            Operand::AlwaysPresent
        ));
        assert!(
            matches!(optional.substitute_row(&text, presence)?, Operand::Presence(p) if p == id)
        );
        assert!(required.substitute_row(&text, constant)?.scalar().is_err());
        assert!(optional.substitute_row(&text, presence)?.scalar().is_err());
        assert!(required.substitute_row(&text, presence).is_err());
        assert!(optional.substitute_row(&text, constant).is_err());
        for slot in [required, optional] {
            assert!(slot.substitute(&text).is_err());
            assert!(slot.substitute_row(&text, None).is_err());
        }
        Ok(())
    }

    #[test]
    fn slot_substitution_enforces_narrowing_boundaries() -> Result<()> {
        let opt_val = Operand::Optional {
            present: ValueId::from_raw(0),
            payload: ValueId::from_raw(1),
        };
        let txt_slot = Slot {
            value: opt_val,
            range: Abs::of(&opt(CoreType::Text { max_bytes: 16 }))?,
            ty: opt(CoreType::Text { max_bytes: 16 }),
        };
        assert!(
            txt_slot
                .substitute_row(&opt(CoreType::Text { max_bytes: 256 }), None)
                .is_err()
        );
        assert!(
            txt_slot
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 256 }),
                    Some(ReadConversion::Narrowed),
                )
                .is_ok()
        );
        assert!(
            txt_slot
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 8 }),
                    Some(ReadConversion::Narrowed),
                )
                .is_err()
        );
        assert!(
            txt_slot
                .substitute_row(
                    &opt(CoreType::Text { max_bytes: 256 }),
                    Some(ReadConversion::PresenceOnly),
                )
                .is_err()
        );

        let enum_ty = CoreType::Enum {
            values: ["a".to_owned()].into_iter().collect(),
        };
        let enum_slot = Slot {
            value: Operand::Scalar(ValueId::from_raw(0)),
            range: Abs::of(&enum_ty)?,
            ty: enum_ty,
        };
        assert!(
            enum_slot
                .substitute_row(
                    &CoreType::Text { max_bytes: 16 },
                    Some(ReadConversion::Narrowed),
                )
                .is_err()
        );
        Ok(())
    }
}
