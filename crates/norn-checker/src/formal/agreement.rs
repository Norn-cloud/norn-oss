//! Concrete symbolic-vs-runtime agreement verification (`#78`).

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{AdmittedCore, CoreEnv, ValidatedInputs, Value as CoreValue, admit_core};
use norn_expr::{EvaluationBudget, Value, evaluate_core_metered};
use norn_ir::PropertyId;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};

use super::law_lock::{BoolFormula, CmpOp, OctTerm, parse_formula};
use super::octagon::{OctagonConstraint, OctagonDomain};

const WITNESS_ALIAS: &str = "w";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicWitness {
    pub witness_id: String,
    pub assignments: BTreeMap<String, i128>,
    pub symbolic_outcome: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgreementVerdict {
    Agreed,
    Violated {
        witness_id: String,
        assignments: BTreeMap<String, i128>,
    },
    Unconfirmed {
        witness_id: String,
        assignments: BTreeMap<String, i128>,
        runtime_result: String,
    },
    Misread {
        witness_id: String,
        assignments: BTreeMap<String, i128>,
        symbolic_outcome: bool,
        runtime_outcome: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MisreadDirection {
    FalsePositive,
    FalseNegative,
}

impl MisreadDirection {
    #[must_use]
    pub const fn symbolic_outcome(self) -> bool {
        matches!(self, Self::FalsePositive)
    }

    #[must_use]
    pub const fn runtime_outcome(self) -> bool {
        matches!(self, Self::FalseNegative)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MisreadDetail {
    pub witness_id: String,
    pub assignments: BTreeMap<String, i128>,
    pub direction: MisreadDirection,
}

impl MisreadDetail {
    #[must_use]
    pub const fn symbolic_outcome(&self) -> bool {
        self.direction.symbolic_outcome()
    }

    #[must_use]
    pub const fn runtime_outcome(&self) -> bool {
        self.direction.runtime_outcome()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgreementReport {
    pub expression: String,
    pub verdicts: Vec<AgreementVerdict>,
    pub compared_paths: usize,
    pub uncompared_paths: usize,
    pub misreads: Vec<MisreadDetail>,
}

impl AgreementReport {
    #[must_use]
    pub fn is_sound_agreement(&self) -> bool {
        self.misreads.is_empty()
    }
}

/// Verifies symbolic predictions for `expression` against [`norn_expr::evaluate_core_metered`].
#[must_use]
pub fn verify_symbolic_agreement(
    expression: &str,
    witnesses: &[SymbolicWitness],
) -> AgreementReport {
    let unconf = |w: &SymbolicWitness, runtime_result: String| AgreementVerdict::Unconfirmed {
        witness_id: w.witness_id.clone(),
        assignments: w.assignments.clone(),
        runtime_result,
    };
    let compiled = match compile_agreement_program(expression) {
        Ok(expr) => expr,
        Err(error) => {
            let reason = format!("compile error: {error}");
            return AgreementReport {
                expression: expression.to_owned(),
                verdicts: witnesses
                    .iter()
                    .map(|w| unconf(w, reason.clone()))
                    .collect(),
                compared_paths: 0,
                uncompared_paths: witnesses.len(),
                misreads: Vec::new(),
            };
        }
    };
    let (mut verdicts, mut misreads) = (Vec::with_capacity(witnesses.len()), Vec::new());
    let (mut compared_paths, mut uncompared_paths) = (0_usize, 0_usize);
    for w in witnesses {
        match evaluate_witness_bool(&compiled, &w.assignments) {
            Ok(rt) => {
                compared_paths = compared_paths.saturating_add(1);
                if rt == w.symbolic_outcome {
                    verdicts.push(if rt {
                        AgreementVerdict::Agreed
                    } else {
                        AgreementVerdict::Violated {
                            witness_id: w.witness_id.clone(),
                            assignments: w.assignments.clone(),
                        }
                    });
                } else {
                    misreads.push(MisreadDetail {
                        witness_id: w.witness_id.clone(),
                        assignments: w.assignments.clone(),
                        direction: if w.symbolic_outcome {
                            MisreadDirection::FalsePositive
                        } else {
                            MisreadDirection::FalseNegative
                        },
                    });
                    verdicts.push(AgreementVerdict::Misread {
                        witness_id: w.witness_id.clone(),
                        assignments: w.assignments.clone(),
                        symbolic_outcome: w.symbolic_outcome,
                        runtime_outcome: rt,
                    });
                }
            }
            Err(res) => {
                uncompared_paths = uncompared_paths.saturating_add(1);
                verdicts.push(unconf(w, res));
            }
        }
    }
    AgreementReport {
        expression: expression.to_owned(),
        verdicts,
        compared_paths,
        uncompared_paths,
        misreads,
    }
}

/// Deterministically extracts a concrete integer assignment satisfying a closed [`OctagonDomain`].
#[must_use]
pub fn extract_integer_model(
    domain: &OctagonDomain,
    var_names: &[&str],
) -> Option<BTreeMap<String, i128>> {
    let mut work = domain.closed();
    if !work.is_satisfiable() {
        return None;
    }
    let ordered: BTreeSet<&str> = var_names.iter().copied().collect();
    let mut model = BTreeMap::new();
    for name in ordered {
        let Some(var) = work.lookup_var(name) else {
            model.insert(name.to_owned(), 0);
            continue;
        };
        let value = match (work.lower_bound(var), work.upper_bound(var)) {
            (Some(l), Some(h)) if l > h => return None,
            (Some(l), Some(h)) => 0_i128.clamp(l, h),
            (Some(l), None) => l.max(0),
            (None, Some(h)) => h.min(0),
            (None, None) => 0,
        };
        let _ = value.checked_mul(2)?;
        let _ = value.checked_neg()?.checked_mul(2)?;
        work.add_constraint(OctagonConstraint::LowerBound { var, bound: value })
            .ok()?;
        work.add_constraint(OctagonConstraint::UpperBound { var, bound: value })
            .ok()?;
        if !work.is_satisfiable() {
            return None;
        }
        model.insert(name.to_owned(), value);
    }
    Some(model)
}

/// Extracts an integer model from `domain` and cross-checks it against the runtime evaluator.
#[must_use]
pub fn verify_octagon_witness(
    witness_id: &str,
    expression: &str,
    domain: &OctagonDomain,
    var_names: &[&str],
    symbolic_outcome: bool,
) -> AgreementReport {
    let Some(assignments) = extract_integer_model(domain, var_names) else {
        return AgreementReport {
            expression: expression.to_owned(),
            verdicts: vec![AgreementVerdict::Unconfirmed {
                witness_id: witness_id.to_owned(),
                assignments: BTreeMap::new(),
                runtime_result: "octagon domain yielded no extractable integer model".to_owned(),
            }],
            compared_paths: 0,
            uncompared_paths: 1,
            misreads: Vec::new(),
        };
    };
    verify_symbolic_agreement(
        expression,
        &[SymbolicWitness {
            witness_id: witness_id.to_owned(),
            assignments,
            symbolic_outcome,
        }],
    )
}

pub(super) fn confirm_law_counterexample(
    old_expr: &str,
    new_expr: &str,
    context_constraints: &[&str],
    counterexample: &BTreeMap<String, i128>,
) -> bool {
    let check = |expr: &str, expected: bool| {
        compile_agreement_program(expr).and_then(|c| evaluate_witness_bool(&c, counterexample))
            == Ok(expected)
    };
    check(old_expr, false)
        && check(new_expr, true)
        && context_constraints.iter().all(|ctx| check(ctx, true))
}

struct CompiledAgreement {
    admitted: AdmittedCore,
    vars: BTreeSet<String>,
}

struct Builder {
    lets: Vec<Let>,
    var_ids: BTreeMap<String, ValueId>,
}

impl Builder {
    fn emit(&mut self, ty: CoreType, op: Op) -> Result<ValueId, String> {
        let idx = u32::try_from(self.lets.len())
            .ok()
            .ok_or("agreement program binding budget exceeded")?;
        let id = ValueId::from_raw(idx);
        self.lets.push(Let { id, ty, op });
        Ok(id)
    }

    fn int_ty() -> CoreType {
        CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        })
    }

    fn int_const(&mut self, val: i64) -> Result<ValueId, String> {
        self.emit(
            CoreType::Int(IntRange { lo: val, hi: val }),
            Op::Const {
                value: Literal::Int(val),
            },
        )
    }

    fn var(&mut self, name: &str) -> Result<ValueId, String> {
        if let Some(id) = self.var_ids.get(name).copied() {
            return Ok(id);
        }
        let path = ReadPath {
            alias: WITNESS_ALIAS.to_owned(),
            hops: Vec::new(),
            property: PropertyId(name.to_owned()),
        };
        let id = self.emit(Self::int_ty(), Op::Read { path })?;
        self.var_ids.insert(name.to_owned(), id);
        Ok(id)
    }

    fn signed(&mut self, name: &str, coeff: i8) -> Result<ValueId, String> {
        let arg = self.var(name)?;
        if coeff >= 0 {
            Ok(arg)
        } else {
            self.emit(
                Self::int_ty(),
                Op::Un {
                    fun: UnOp::Neg,
                    arg,
                },
            )
        }
    }

    fn term(&mut self, term: &OctTerm) -> Result<ValueId, String> {
        match term.0.as_slice() {
            [] => self.int_const(0),
            [(name, c)] => self.signed(name, *c),
            [(l, cl), (r, cr)] => {
                let (fun, lhs, rhs) = match (cl, cr) {
                    (1, -1) => (BinOp::Sub, self.var(l)?, self.var(r)?),
                    (-1, 1) => (BinOp::Sub, self.var(r)?, self.var(l)?),
                    _ => (BinOp::Add, self.signed(l, *cl)?, self.signed(r, *cr)?),
                };
                self.emit(Self::int_ty(), Op::Bin { fun, lhs, rhs })
            }
            _ => Err("comparison outside 2-variable unit-coefficient octagon".to_owned()),
        }
    }

    fn formula(&mut self, f: &BoolFormula) -> Result<ValueId, String> {
        match f {
            BoolFormula::Bool(flag) => self.emit(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(*flag),
                },
            ),
            BoolFormula::Atom(term, op, rhs) => {
                let lhs = self.term(term)?;
                let v = i64::try_from(*rhs)
                    .ok()
                    .ok_or_else(|| format!("constant `{rhs}` outside Core i64 range"))?;
                let rhs = self.int_const(v)?;
                let fun = match op {
                    CmpOp::Le => BinOp::Le,
                    CmpOp::Lt => BinOp::Lt,
                    CmpOp::Ge => BinOp::Ge,
                    CmpOp::Gt => BinOp::Gt,
                    CmpOp::Eq => BinOp::Eq,
                    CmpOp::Ne => BinOp::Ne,
                };
                self.emit(CoreType::Bool, Op::Bin { fun, lhs, rhs })
            }
            BoolFormula::Not(inner) => {
                let arg = self.formula(inner)?;
                self.emit(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    },
                )
            }
            BoolFormula::And(l, r) | BoolFormula::Or(l, r) => {
                let (lhs, rhs) = (self.formula(l)?, self.formula(r)?);
                let fun = if matches!(f, BoolFormula::And(..)) {
                    BinOp::And
                } else {
                    BinOp::Or
                };
                self.emit(CoreType::Bool, Op::Bin { fun, lhs, rhs })
            }
        }
    }
}

fn compile_agreement_program(expression: &str) -> Result<CompiledAgreement, String> {
    let mut vars = BTreeSet::new();
    let formula = parse_formula(expression, &mut vars)?;
    let mut b = Builder {
        lets: Vec::new(),
        var_ids: BTreeMap::new(),
    };
    let result = b.formula(&formula)?;
    let program = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: b.lets,
            result,
        },
    };
    let env = CoreEnv {
        aliases: BTreeMap::from([(WITNESS_ALIAS.to_owned(), ReadSource::Snapshot)]),
        budget: 1_000_000,
    };
    Ok(CompiledAgreement {
        admitted: admit_core(program, &env).map_err(|e| e.to_string())?,
        vars,
    })
}

fn evaluate_witness_bool(
    compiled: &CompiledAgreement,
    assignments: &BTreeMap<String, i128>,
) -> Result<bool, String> {
    let mut reads = BTreeMap::new();
    for var in &compiled.vars {
        let val = assignments
            .get(var)
            .ok_or_else(|| format!("missing assignment for `{var}`"))?;
        let iv = i64::try_from(*val)
            .ok()
            .ok_or_else(|| format!("unrepresentable integer `{val}` for `{var}`"))?;
        reads.insert(
            ReadPath {
                alias: WITNESS_ALIAS.to_owned(),
                hops: Vec::new(),
                property: PropertyId(var.clone()),
            },
            CoreValue::Int(iv),
        );
    }
    let validated = ValidatedInputs::new(&compiled.admitted, Vec::new(), reads)
        .map_err(|e| format!("runtime input error: {e}"))?;
    let eval = evaluate_core_metered(&compiled.admitted, &validated, EvaluationBudget::default())
        .result
        .map_err(|e| format!("runtime error: {e}"))?;
    match eval.value() {
        Value::Bool(flag) => Ok(*flag),
        Value::Null => Err("non-boolean runtime result: null".to_owned()),
        Value::Number(n) => Err(format!("non-boolean runtime result: {n}")),
        Value::String(s) => Err(format!("non-boolean runtime result: {s:?}")),
        Value::Array(_) => Err("non-boolean runtime result: array".to_owned()),
        Value::Object(_) => Err("non-boolean runtime result: object".to_owned()),
    }
}
