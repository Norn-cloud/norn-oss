use std::collections::BTreeMap;

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::{BinOp, Block, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;

use crate::model::{
    ActionModel, FieldDomain, FieldValue, LawSpec, McError, McModel, McProgram, Update, binding,
};

#[derive(Clone)]
struct VarInfo {
    name: String,
    is_bool: bool,
    enum_codes: BTreeMap<String, i64>,
    initial: String,
}

struct SymbolicLayout {
    vars: Vec<VarInfo>,
    field_map: BTreeMap<(ClaimRef, PropertyId), usize>,
}

impl SymbolicLayout {
    fn from_model(model: &McModel, smt: bool) -> Result<Self, McError> {
        model.validate()?;
        let mut vars = Vec::new();
        let mut field_map = BTreeMap::new();
        for (obj_idx, (claim, overrides)) in model.initial.iter().enumerate() {
            let ty = model.type_of(claim)?;
            for (prop_idx, (prop, spec)) in ty.fields.iter().enumerate() {
                let name = format!("v_{obj_idx}_{prop_idx}");
                let mut enum_codes = BTreeMap::new();
                let is_bool = matches!(spec.domain, FieldDomain::Bool);
                if let FieldDomain::Enum(values) = &spec.domain {
                    for (code_idx, variant) in values.iter().enumerate() {
                        let code = i64::try_from(code_idx)
                            .map_err(|_ovf| McError::Invalid("enum domain overflow".into()))?;
                        enum_codes.insert(variant.clone(), code);
                    }
                }
                let init_val = overrides.get(prop).unwrap_or(&spec.initial);
                let initial = format_field_value(init_val, &enum_codes, smt)?;
                let var_idx = vars.len();
                vars.push(VarInfo {
                    name,
                    is_bool,
                    enum_codes,
                    initial,
                });
                field_map.insert((claim.clone(), prop.clone()), var_idx);
            }
        }
        Ok(Self { vars, field_map })
    }

    fn var_for(&self, claim: &ClaimRef, prop: &PropertyId) -> Result<&VarInfo, McError> {
        let idx = self
            .field_map
            .get(&(claim.clone(), prop.clone()))
            .copied()
            .ok_or_else(|| McError::Unsupported(format!("unmapped field {}", prop.0)))?;
        self.vars
            .get(idx)
            .ok_or_else(|| McError::Invalid("missing symbolic var".into()))
    }
}

fn format_field_value(
    val: &FieldValue,
    enum_codes: &BTreeMap<String, i64>,
    smt: bool,
) -> Result<String, McError> {
    match val {
        FieldValue::Bool(flag) => Ok(if *flag { "true" } else { "false" }.to_owned()),
        FieldValue::Int(n) => Ok(format_int(*n, smt)),
        FieldValue::Enum(text) => {
            let code = enum_codes
                .get(text)
                .copied()
                .ok_or_else(|| McError::Invalid(format!("unknown enum variant {text}")))?;
            Ok(format_int(code, smt))
        }
    }
}

fn format_int(n: i64, smt: bool) -> String {
    if smt && n < 0 {
        format!("(- {})", n.unsigned_abs())
    } else {
        n.to_string()
    }
}

type EnumCodes = BTreeMap<String, i64>;
type LoweredVal<'a> = (String, Option<&'a EnumCodes>);
type LowerEnv<'a> = BTreeMap<ValueId, LoweredVal<'a>>;

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

fn lower_block(
    block: &Block,
    aliases: &BTreeMap<String, ClaimRef>,
    layout: &SymbolicLayout,
    smt: bool,
) -> Result<String, McError> {
    let mut env: LowerEnv<'_> = BTreeMap::new();
    for binding_let in &block.lets {
        let (rendered, enum_ctx) = lower_op(&binding_let.op, aliases, layout, &env, smt)?;
        env.insert(binding_let.id, (rendered, enum_ctx));
    }
    env.get(&block.result)
        .map(|(expr, _)| expr.clone())
        .ok_or_else(|| McError::Invalid("missing block result".into()))
}

fn lower_un(fun: UnOp, arg: ValueId, env: &LowerEnv<'_>, smt: bool) -> Result<String, McError> {
    let (a, _) = env
        .get(&arg)
        .ok_or_else(|| McError::Invalid("missing unop arg".into()))?;
    match fun {
        UnOp::Not => Ok(if smt {
            format!("(not {a})")
        } else {
            format!("(!({a}))")
        }),
        UnOp::Neg => Ok(if smt {
            format!("(- {a})")
        } else {
            format!("(-({a}))")
        }),
        UnOp::Abs => Ok(if smt {
            format!("(ite (< {a} 0) (- {a}) {a})")
        } else {
            format!("(if ({a}) < 0 {{ -({a}) }} else {{ {a} }})")
        }),
        UnOp::IsSome | UnOp::Len | UnOp::Trim => {
            Err(McError::Unsupported("symbolic unary op".into()))
        }
    }
}

fn lower_op<'a>(
    op: &Op,
    aliases: &BTreeMap<String, ClaimRef>,
    layout: &'a SymbolicLayout,
    env: &LowerEnv<'a>,
    smt: bool,
) -> Result<LoweredVal<'a>, McError> {
    match op {
        Op::Const { value } => match value {
            Literal::Bool(b) => Ok((if *b { "true" } else { "false" }.to_owned(), None)),
            Literal::Int(n) => Ok((format_int(*n, smt), None)),
            Literal::Enum(text) => Ok((format!("__ENUM__:{text}"), None)),
            Literal::Decimal(_) | Literal::Text(_) | Literal::Date(_) | Literal::None => {
                Err(McError::Unsupported("symbolic literal kind".into()))
            }
        },
        Op::Read { path } => {
            if !path.hops.is_empty() {
                return Err(McError::Unsupported(
                    "link hops in symbolic lowering".into(),
                ));
            }
            let claim = aliases
                .get(&path.alias)
                .ok_or_else(|| McError::Unsupported(format!("alias {}", path.alias)))?;
            let var = layout.var_for(claim, &path.property)?;
            let expr = if smt {
                var.name.clone()
            } else {
                format!("self.{}", var.name)
            };
            let ctx = (!var.enum_codes.is_empty()).then_some(&var.enum_codes);
            Ok((expr, ctx))
        }
        Op::Un { fun, arg } => Ok((lower_un(*fun, *arg, env, smt)?, None)),
        Op::Bin { fun, lhs, rhs } => lower_bin(*fun, *lhs, *rhs, env, smt),
        Op::If {
            cond,
            then,
            otherwise,
        } => {
            let (c, _) = env
                .get(cond)
                .ok_or_else(|| McError::Invalid("missing if cond".into()))?;
            let t = lower_block(then, aliases, layout, smt)?;
            let e = lower_block(otherwise, aliases, layout, smt)?;
            let expr = if smt {
                format!("(ite {c} {t} {e})")
            } else {
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            };
            Ok((expr, None))
        }
        Op::Param { .. }
        | Op::Exists { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::ListQuery { .. }
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => Err(McError::Unsupported("symbolic op".into())),
    }
}

fn resolve_enum_token(
    raw: &str,
    ctx: Option<&BTreeMap<String, i64>>,
    smt: bool,
) -> Result<String, McError> {
    if let Some(variant) = raw.strip_prefix("__ENUM__:") {
        let codes = ctx.ok_or_else(|| McError::Unsupported("untyped enum literal".into()))?;
        let code = codes
            .get(variant)
            .copied()
            .ok_or_else(|| McError::Invalid(format!("unknown enum {variant}")))?;
        Ok(format_int(code, smt))
    } else {
        Ok(raw.to_owned())
    }
}

fn lower_bin<'a>(
    fun: BinOp,
    lhs: ValueId,
    rhs: ValueId,
    env: &LowerEnv<'a>,
    smt: bool,
) -> Result<LoweredVal<'a>, McError> {
    let (lr, lc) = env
        .get(&lhs)
        .ok_or_else(|| McError::Invalid("missing bin lhs".into()))?;
    let (rr, rc) = env
        .get(&rhs)
        .ok_or_else(|| McError::Invalid("missing bin rhs".into()))?;
    let shared_ctx = (*lc).or(*rc);
    let l = resolve_enum_token(lr, shared_ctx, smt)?;
    let r = resolve_enum_token(rr, shared_ctx, smt)?;
    let expr = match fun {
        BinOp::Add => format_bin("+", &l, &r, smt),
        BinOp::Sub => format_bin("-", &l, &r, smt),
        BinOp::Mul => format_bin("*", &l, &r, smt),
        BinOp::Lt => format_bin("<", &l, &r, smt),
        BinOp::Le => format_bin("<=", &l, &r, smt),
        BinOp::Gt => format_bin(">", &l, &r, smt),
        BinOp::Ge => format_bin(">=", &l, &r, smt),
        BinOp::Eq => {
            if smt {
                format!("(= {l} {r})")
            } else {
                format!("(({l}) == ({r}))")
            }
        }
        BinOp::Ne => {
            if smt {
                format!("(not (= {l} {r}))")
            } else {
                format!("(({l}) != ({r}))")
            }
        }
        BinOp::And => {
            if smt {
                format!("(and {l} {r})")
            } else {
                format!("(({l}) && ({r}))")
            }
        }
        BinOp::Or => {
            if smt {
                format!("(or {l} {r})")
            } else {
                format!("(({l}) || ({r}))")
            }
        }
        BinOp::Min => {
            if smt {
                format!("(ite (<= {l} {r}) {l} {r})")
            } else {
                format!("(if ({l}) <= ({r}) {{ {l} }} else {{ {r} }})")
            }
        }
        BinOp::Max => {
            if smt {
                format!("(ite (>= {l} {r}) {l} {r})")
            } else {
                format!("(if ({l}) >= ({r}) {{ {l} }} else {{ {r} }})")
            }
        }
        BinOp::TryMul | BinOp::NearestQuotients => {
            return Err(McError::Unsupported("symbolic binop".into()));
        }
    };
    Ok((expr, None))
}

fn format_bin(op: &str, l: &str, r: &str, smt: bool) -> String {
    if smt {
        format!("({op} {l} {r})")
    } else {
        format!("(({l}) {op} ({r}))")
    }
}

fn lower_program(
    prog: &McProgram,
    aliases: &BTreeMap<String, ClaimRef>,
    layout: &SymbolicLayout,
    smt: bool,
) -> Result<String, McError> {
    lower_block(&prog.core.program().body, aliases, layout, smt)
}

fn action_parts(
    model: &McModel,
    action: &ActionModel,
    layout: &SymbolicLayout,
    smt: bool,
) -> Result<(Vec<String>, BTreeMap<String, String>), McError> {
    let mut guards = Vec::new();
    let mut updates = BTreeMap::new();
    if let Some((slot, trans_id)) = &action.transition {
        let claim = binding(action, slot)?;
        let lc = model
            .lifecycle_of(claim)
            .ok_or_else(|| McError::Invalid("missing lifecycle".into()))?;
        let tr = lc
            .transition(trans_id)
            .ok_or_else(|| McError::Invalid("missing transition".into()))?;
        let var = layout.var_for(claim, &lc.property)?;
        let cur = if smt {
            var.name.clone()
        } else {
            format!("self.{}", var.name)
        };
        let mut from_disj = Vec::new();
        for from_state in &tr.from {
            let code =
                format_field_value(&FieldValue::Enum(from_state.clone()), &var.enum_codes, smt)?;
            if smt {
                from_disj.push(format!("(= {cur} {code})"));
            } else {
                from_disj.push(format!("({cur} == {code})"));
            }
        }
        if !from_disj.is_empty() {
            let cond = if smt {
                format!("(or {})", from_disj.join(" "))
            } else {
                format!("({})", from_disj.join(" || "))
            };
            guards.push(cond);
        }
        let to_code = format_field_value(&FieldValue::Enum(tr.to.clone()), &var.enum_codes, smt)?;
        updates.insert(var.name.clone(), to_code);
    }
    if let Some(guard) = &action.guard {
        guards.push(lower_program(guard, &action.bindings, layout, smt)?);
    }
    for refusal in &action.refusals {
        let r = lower_program(refusal, &action.bindings, layout, smt)?;
        guards.push(if smt {
            format!("(not {r})")
        } else {
            format!("(!({r}))")
        });
    }
    for write in &action.writes {
        let claim = binding(action, &write.target.alias)?;
        let var = layout.var_for(claim, &write.target.property)?;
        let cur = if smt {
            var.name.clone()
        } else {
            format!("self.{}", var.name)
        };
        let rhs = match &write.update {
            Update::Set(val) => format_field_value(val, &var.enum_codes, smt)?,
            Update::Add(delta) => format_bin("+", &cur, &format_int(*delta, smt), smt),
            Update::Core(prog) => lower_program(prog, &action.bindings, layout, smt)?,
        };
        updates.insert(var.name.clone(), rhs);
    }
    Ok((guards, updates))
}

fn lower_law(law: &LawSpec, layout: &SymbolicLayout, smt: bool) -> Result<String, McError> {
    match law {
        LawSpec::Invariant {
            aliases, program, ..
        }
        | LawSpec::WhilePresent {
            aliases, program, ..
        } => lower_program(program, aliases, layout, smt),
        LawSpec::Conservation { terms, total, .. } => {
            let mut sum = format_int(0, smt);
            for (claim, prop) in terms {
                let var = layout.var_for(claim, prop)?;
                let cur = if smt {
                    var.name.clone()
                } else {
                    format!("self.{}", var.name)
                };
                sum = format_bin("+", &sum, &cur, smt);
            }
            let tot = format_int(*total, smt);
            Ok(if smt {
                format!("(= {sum} {tot})")
            } else {
                format!("(({sum}) == ({tot}))")
            })
        }
    }
}

pub fn emit_chc_horn(model: &McModel) -> Result<String, McError> {
    let layout = SymbolicLayout::from_model(model, true)?;
    let mut out = String::new();
    push_line(&mut out, "(set-logic HORN)");
    let sorts: Vec<&str> = layout
        .vars
        .iter()
        .map(|v| if v.is_bool { "Bool" } else { "Int" })
        .collect();
    push_line(
        &mut out,
        &format!("(declare-fun Inv ({}) Bool)", sorts.join(" ")),
    );
    let binders: Vec<String> = layout
        .vars
        .iter()
        .map(|v| format!("({} {})", v.name, if v.is_bool { "Bool" } else { "Int" }))
        .collect();
    let var_names: Vec<&str> = layout.vars.iter().map(|v| v.name.as_str()).collect();
    let init_eqs: Vec<String> = layout
        .vars
        .iter()
        .map(|v| format!("(= {} {})", v.name, v.initial))
        .collect();
    push_line(
        &mut out,
        &format!(
            "(assert (forall ({}) (=> (and {}) (Inv {}))))",
            binders.join(" "),
            init_eqs.join(" "),
            var_names.join(" ")
        ),
    );
    for action in &model.actions {
        let (guards, updates) = action_parts(model, action, &layout, true)?;
        let next_args: Vec<String> = layout
            .vars
            .iter()
            .map(|v| {
                updates
                    .get(&v.name)
                    .cloned()
                    .unwrap_or_else(|| v.name.clone())
            })
            .collect();
        let mut lhs = vec![format!("(Inv {})", var_names.join(" "))];
        lhs.extend(guards);
        push_line(
            &mut out,
            &format!(
                "(assert (forall ({}) (=> (and {}) (Inv {}))))",
                binders.join(" "),
                lhs.join(" "),
                next_args.join(" ")
            ),
        );
    }
    for law in &model.laws {
        let inv = lower_law(law, &layout, true)?;
        push_line(
            &mut out,
            &format!(
                "(assert (forall ({}) (=> (and (Inv {}) (not {})) false)))",
                binders.join(" "),
                var_names.join(" "),
                inv
            ),
        );
    }
    push_line(&mut out, "(check-sat)");
    Ok(out)
}

pub fn emit_spock_spec(model: &McModel, model_name: &str) -> Result<String, McError> {
    let layout = SymbolicLayout::from_model(model, false)?;
    let mut out = String::new();
    let fields: Vec<String> = layout
        .vars
        .iter()
        .map(|v| format!("{}: {}", v.name, if v.is_bool { "Bool" } else { "Int" }))
        .collect();
    push_line(
        &mut out,
        &format!("struct State {{ {} }}", fields.join(", ")),
    );
    push_line(&mut out, "impl State {");
    let inits: Vec<String> = layout
        .vars
        .iter()
        .map(|v| format!("{}: {}", v.name, v.initial))
        .collect();
    push_line(
        &mut out,
        &format!(
            "    action init() -> State {{ State {{ {} }} }}",
            inits.join(", ")
        ),
    );
    let mut action_calls = Vec::new();
    for (idx, action) in model.actions.iter().enumerate() {
        let fn_name = format!("act_{idx}");
        let (guards, updates) = action_parts(model, action, &layout, false)?;
        push_line(&mut out, &format!("    action {fn_name}(self) -> State {{"));
        for g in guards {
            push_line(&mut out, &format!("        require {g};"));
        }
        let assign: Vec<String> = updates.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        if assign.is_empty() {
            push_line(&mut out, "        self");
        } else {
            push_line(
                &mut out,
                &format!("        Self {{ ..self, {} }}", assign.join(", ")),
            );
        }
        push_line(&mut out, "    }");
        action_calls.push(format!("self.{fn_name}()"));
    }
    if action_calls.is_empty() {
        push_line(&mut out, "    action next(self) -> State { self }");
    } else {
        push_line(
            &mut out,
            &format!(
                "    action next(self) -> State {{ any {{ {} }} }}",
                action_calls.join(", ")
            ),
        );
    }
    let mut inv_names = Vec::new();
    for (idx, law) in model.laws.iter().enumerate() {
        let inv_name = format!("inv_{idx}");
        let expr = lower_law(law, &layout, false)?;
        push_line(
            &mut out,
            &format!("    fn {inv_name}(self) -> Bool {{ {expr} }}"),
        );
        inv_names.push(format!("State::{inv_name}"));
    }
    push_line(&mut out, "}");
    push_line(&mut out, &format!("model {model_name} {{"));
    push_line(&mut out, "    init = State::init;");
    push_line(&mut out, "    next = State::next;");
    push_line(
        &mut out,
        &format!("    invariants = [{}];", inv_names.join(", ")),
    );
    push_line(&mut out, "    deadlock = false;");
    push_line(&mut out, "}");
    Ok(out)
}
