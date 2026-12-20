use std::collections::BTreeMap;

use super::super::agreement::Solver;
use super::super::explicit::expr::{Compare, Node};
use super::super::explicit::linear;
use super::super::solver::{Affine, WitnessOutcome, decide_and_extract_integer_witness};

const SOLVER_WORK_BUDGET: u64 = 500_000;
const MAX_TOKENS: usize = 16_384;

#[derive(Debug, Default, Clone, Copy)]
pub struct LinearSolver;

impl Solver for LinearSolver {
    fn run(&mut self, script: &str) -> Result<String, String> {
        solve_smt_script(script)
    }
}

#[derive(Debug, Clone)]
enum SExpr {
    Atom(String),
    List(Vec<Self>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputKind {
    StatusOnly,
    GetValue,
    GetModel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarSort {
    Int,
    Uninterpreted,
}

fn tokenize(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for line in input.lines() {
        let code = line.split(';').next().unwrap_or(line);
        for ch in code.chars() {
            if tokens.len() > MAX_TOKENS {
                return Err("SMT script token limit exceeded".into());
            }
            match ch {
                '(' | ')' => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                    tokens.push(ch.to_string());
                }
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    Ok(tokens)
}

fn parse_sexprs(tokens: &[String]) -> Result<Vec<SExpr>, String> {
    let mut pos = 0_usize;
    let mut out = Vec::new();
    while pos < tokens.len() {
        out.push(parse_one(tokens, &mut pos, 0)?);
    }
    Ok(out)
}

fn parse_one(tokens: &[String], pos: &mut usize, depth: usize) -> Result<SExpr, String> {
    if depth > 64 {
        return Err("SMT script nesting limit exceeded".into());
    }
    let token = tokens.get(*pos).ok_or("unexpected end of SMT script")?;
    *pos = pos.saturating_add(1);
    if token == "(" {
        let mut items = Vec::new();
        while let Some(next) = tokens.get(*pos) {
            if next == ")" {
                *pos = pos.saturating_add(1);
                return Ok(SExpr::List(items));
            }
            items.push(parse_one(tokens, pos, depth.saturating_add(1))?);
        }
        Err("unclosed SMT s-expression".into())
    } else if token == ")" {
        Err("unexpected closing parenthesis in SMT script".into())
    } else {
        Ok(SExpr::Atom(token.clone()))
    }
}

fn parse_int(expr: &SExpr) -> Option<i128> {
    match expr {
        SExpr::Atom(text) => text.parse::<i128>().ok(),
        SExpr::List(items) => match items.as_slice() {
            [SExpr::Atom(op), inner] if op == "-" => parse_int(inner)?.checked_neg(),
            _ => None,
        },
    }
}

fn lower_term(expr: &SExpr, slots: &BTreeMap<String, usize>) -> Result<Node, String> {
    if let Some(value) = parse_int(expr) {
        return Ok(Node::Int(value));
    }
    match expr {
        SExpr::Atom(name) => {
            if let Some(&slot) = slots.get(name) {
                Ok(Node::Slot(slot))
            } else {
                Err(format!("unknown SMT term atom `{name}`"))
            }
        }
        SExpr::List(items) => {
            let Some((SExpr::Atom(op), args)) = items.split_first() else {
                return Err("malformed SMT term list".into());
            };
            match op.as_str() {
                "+" => {
                    let mut iter = args.iter();
                    let mut acc = match iter.next() {
                        Some(first) => lower_term(first, slots)?,
                        None => Node::Int(0),
                    };
                    for next in iter {
                        acc = Node::Sum(Box::new(acc), Box::new(lower_term(next, slots)?), false);
                    }
                    Ok(acc)
                }
                "-" => match args {
                    [only] => Ok(Node::Neg(Box::new(lower_term(only, slots)?))),
                    [first, rest @ ..] => {
                        let mut acc = lower_term(first, slots)?;
                        for next in rest {
                            acc =
                                Node::Sum(Box::new(acc), Box::new(lower_term(next, slots)?), true);
                        }
                        Ok(acc)
                    }
                    [] => Err("empty `-` term".into()),
                },
                "*" => match args {
                    [left, right] => {
                        let (factor, var_expr) = if let Some(c) = parse_int(left) {
                            (c, right)
                        } else if let Some(c) = parse_int(right) {
                            (c, left)
                        } else {
                            return Err("nonlinear multiplication".into());
                        };
                        let inner = lower_term(var_expr, slots)?;
                        scale_node(&inner, factor)
                    }
                    _ => Err("unsupported `*` arity".into()),
                },
                _ => Err(format!("unsupported SMT term operator `{op}`")),
            }
        }
    }
}

fn scale_node(node: &Node, factor: i128) -> Result<Node, String> {
    if factor == 0 {
        return Ok(Node::Int(0));
    }
    if factor == 1 {
        return Ok(node.clone());
    }
    if factor == -1 {
        return Ok(Node::Neg(Box::new(node.clone())));
    }
    match node {
        Node::Int(value) => value
            .checked_mul(factor)
            .map(Node::Int)
            .ok_or_else(|| "integer overflow in linear term".into()),
        Node::Slot(_) => Ok(Node::Scale(factor, Box::new(node.clone()))),
        Node::Scale(inner_factor, inner) => {
            let combined = inner_factor
                .checked_mul(factor)
                .ok_or_else(|| "integer overflow in linear term".to_owned())?;
            scale_node(inner, combined)
        }
        Node::Neg(inner) => scale_node(inner, factor.checked_neg().ok_or("overflow")?),
        Node::Sum(left, right, subtract) => Ok(Node::Sum(
            Box::new(scale_node(left, factor)?),
            Box::new(scale_node(right, factor)?),
            *subtract,
        )),
        Node::Bool(_) | Node::Not(_) | Node::Compare(..) | Node::Logic(..) => {
            Err("boolean inside numeric multiplication".into())
        }
    }
}

fn lower_formula(expr: &SExpr, slots: &BTreeMap<String, usize>) -> Result<Node, String> {
    match expr {
        SExpr::Atom(atom) if atom == "true" => Ok(Node::Bool(true)),
        SExpr::Atom(atom) if atom == "false" => Ok(Node::Bool(false)),
        SExpr::Atom(other) => Err(format!("unexpected formula atom `{other}`")),
        SExpr::List(items) => {
            let Some((SExpr::Atom(op), args)) = items.split_first() else {
                return Err("malformed SMT formula".into());
            };
            match op.as_str() {
                "and" => {
                    let parts = args
                        .iter()
                        .map(|arg| lower_formula(arg, slots))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Node::Logic(true, parts))
                }
                "or" => {
                    let parts = args
                        .iter()
                        .map(|arg| lower_formula(arg, slots))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Node::Logic(false, parts))
                }
                "not" => match args {
                    [inner] => Ok(Node::Not(Box::new(lower_formula(inner, slots)?))),
                    _ => Err("invalid `not` arity".into()),
                },
                "=>" => match args {
                    [ante, cons] => Ok(Node::Logic(
                        false,
                        vec![
                            Node::Not(Box::new(lower_formula(ante, slots)?)),
                            lower_formula(cons, slots)?,
                        ],
                    )),
                    _ => Err("invalid `=>` arity".into()),
                },
                "distinct" => {
                    if args.len() != 2 {
                        return Err("`distinct` requires 2 arguments".into());
                    }
                    let (Some(left), Some(right)) = (args.first(), args.get(1)) else {
                        return Err("`distinct` requires 2 arguments".into());
                    };
                    Ok(Node::Compare(
                        Compare::Ne,
                        Box::new(lower_term(left, slots)?),
                        Box::new(lower_term(right, slots)?),
                    ))
                }
                "=" | "<=" | ">=" | "<" | ">" => {
                    let cmp = match op.as_str() {
                        "=" => Compare::Eq,
                        "<=" => Compare::Le,
                        ">=" => Compare::Ge,
                        "<" => Compare::Lt,
                        _ => Compare::Gt,
                    };
                    if args.len() < 2 {
                        return Err("comparison requires at least 2 arguments".into());
                    }
                    let lowered = args
                        .iter()
                        .map(|arg| lower_term(arg, slots))
                        .collect::<Result<Vec<_>, _>>()?;
                    let mut pairs = Vec::with_capacity(lowered.len().saturating_sub(1));
                    for pair in lowered.windows(2) {
                        let [left, right] = pair else {
                            continue;
                        };
                        pairs.push(Node::Compare(
                            cmp,
                            Box::new(left.clone()),
                            Box::new(right.clone()),
                        ));
                    }
                    Ok(if pairs.len() == 1 {
                        pairs.into_iter().next().unwrap_or(Node::Bool(true))
                    } else {
                        Node::Logic(true, pairs)
                    })
                }
                _ => Err(format!("unsupported SMT formula operator `{op}`")),
            }
        }
    }
}

fn eval_term(expr: &SExpr, env: &BTreeMap<String, i128>) -> Option<i128> {
    if let Some(value) = parse_int(expr) {
        return Some(value);
    }
    match expr {
        SExpr::Atom(name) => env.get(name).copied(),
        SExpr::List(items) => {
            let (SExpr::Atom(op), args) = items.split_first()? else {
                return None;
            };
            match op.as_str() {
                "+" => args
                    .iter()
                    .try_fold(0_i128, |acc, arg| acc.checked_add(eval_term(arg, env)?)),
                "-" => match args {
                    [only] => eval_term(only, env)?.checked_neg(),
                    [first, rest @ ..] => {
                        let init = eval_term(first, env)?;
                        rest.iter()
                            .try_fold(init, |acc, arg| acc.checked_sub(eval_term(arg, env)?))
                    }
                    [] => None,
                },
                "*" => args
                    .iter()
                    .try_fold(1_i128, |acc, arg| acc.checked_mul(eval_term(arg, env)?)),
                _ => None,
            }
        }
    }
}

fn eval_formula(expr: &SExpr, env: &BTreeMap<String, i128>) -> Option<bool> {
    match expr {
        SExpr::Atom(atom) if atom == "true" => Some(true),
        SExpr::Atom(atom) if atom == "false" => Some(false),
        SExpr::Atom(_) => None,
        SExpr::List(items) => {
            let (SExpr::Atom(op), args) = items.split_first()? else {
                return None;
            };
            match op.as_str() {
                "and" => args
                    .iter()
                    .try_fold(true, |acc, arg| Some(acc && eval_formula(arg, env)?)),
                "or" => args
                    .iter()
                    .try_fold(false, |acc, arg| Some(acc || eval_formula(arg, env)?)),
                "not" => match args {
                    [inner] => Some(!eval_formula(inner, env)?),
                    _ => None,
                },
                "=>" => match args {
                    [ante, cons] => Some(!eval_formula(ante, env)? || eval_formula(cons, env)?),
                    _ => None,
                },
                "distinct" => match args {
                    [left, right] => Some(eval_term(left, env)? != eval_term(right, env)?),
                    _ => None,
                },
                "=" | "<=" | ">=" | "<" | ">" => {
                    let values: Option<Vec<i128>> =
                        args.iter().map(|arg| eval_term(arg, env)).collect();
                    let values = values?;
                    Some(values.windows(2).all(|pair| {
                        let [left, right] = pair else {
                            return false;
                        };
                        match op.as_str() {
                            "=" => left == right,
                            "<=" => left <= right,
                            ">=" => left >= right,
                            "<" => left < right,
                            _ => left > right,
                        }
                    }))
                }
                _ => None,
            }
        }
    }
}

fn format_smt_int(value: i128) -> String {
    if value < 0 {
        format!("(- {})", value.unsigned_abs())
    } else {
        value.to_string()
    }
}

fn format_sat_output(
    names: &[(String, VarSort)],
    env: &BTreeMap<String, i128>,
    output_kind: OutputKind,
) -> String {
    match output_kind {
        OutputKind::StatusOnly => "sat".to_owned(),
        OutputKind::GetValue => {
            let pairs: Vec<String> = names
                .iter()
                .map(|(sym, _)| {
                    format!(
                        "({sym} {})",
                        format_smt_int(env.get(sym).copied().unwrap_or(0))
                    )
                })
                .collect();
            format!("sat\n({})", pairs.join(" "))
        }
        OutputKind::GetModel => {
            let defs: Vec<String> = names
                .iter()
                .map(|(sym, sort)| {
                    let val = env.get(sym).copied().unwrap_or(0);
                    match sort {
                        VarSort::Int => {
                            format!("  (define-fun {sym} () Int {})", format_smt_int(val))
                        }
                        VarSort::Uninterpreted => {
                            format!("  (define-fun {sym} () Text (as @Text!{val} Text))")
                        }
                    }
                })
                .collect();
            format!("sat\n(\n{}\n)", defs.join("\n"))
        }
    }
}

struct ParsedScript {
    names: Vec<(String, VarSort)>,
    slots: BTreeMap<String, usize>,
    assertions: Vec<SExpr>,
    output_kind: OutputKind,
}

fn parse_script(script: &str) -> Result<ParsedScript, String> {
    let tokens = tokenize(script)?;
    let forms = parse_sexprs(&tokens)?;
    let mut names: Vec<(String, VarSort)> = Vec::new();
    let mut slots: BTreeMap<String, usize> = BTreeMap::new();
    let mut assertions: Vec<SExpr> = Vec::new();
    let mut output_kind = OutputKind::StatusOnly;

    for form in forms {
        let SExpr::List(items) = form else {
            continue;
        };
        let Some((SExpr::Atom(head), args)) = items.split_first() else {
            continue;
        };
        match head.as_str() {
            "declare-const" => {
                if let [SExpr::Atom(sym), SExpr::Atom(sort)] = args
                    && !slots.contains_key(sym)
                {
                    let kind = match sort.as_str() {
                        "Int" => Some(VarSort::Int),
                        "Text" => Some(VarSort::Uninterpreted),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        let slot = names.len();
                        slots.insert(sym.clone(), slot);
                        names.push((sym.clone(), kind));
                    }
                }
            }
            "assert" => {
                if let [body] = args {
                    assertions.push(body.clone());
                }
            }
            "get-value" => output_kind = OutputKind::GetValue,
            "get-model" => output_kind = OutputKind::GetModel,
            _ => {}
        }
    }
    Ok(ParsedScript {
        names,
        slots,
        assertions,
        output_kind,
    })
}

fn solve_smt_script(script: &str) -> Result<String, String> {
    let ParsedScript {
        names,
        slots,
        assertions,
        output_kind,
    } = parse_script(script)?;

    let mut bounds: Vec<(i128, i128)> =
        vec![(-1_000_000_000_000_000_000, 1_000_000_000_000_000_000); names.len()];
    for assertion in &assertions {
        if let SExpr::List(items) = assertion
            && let [SExpr::Atom(op), lo_expr, SExpr::Atom(sym), hi_expr] = items.as_slice()
            && op == "<="
            && let (Some(lo), Some(hi), Some(&slot)) =
                (parse_int(lo_expr), parse_int(hi_expr), slots.get(sym))
            && let Some(entry) = bounds.get_mut(slot)
        {
            entry.0 = entry.0.max(lo);
            entry.1 = entry.1.min(hi);
        }
    }

    let mut nodes = Vec::with_capacity(assertions.len());
    for assertion in &assertions {
        nodes.push(lower_formula(assertion, &slots)?);
    }
    let root = Node::Logic(true, nodes);
    let mut substitution = BTreeMap::new();
    for slot in 0..names.len() {
        substitution.insert(
            slot,
            Affine {
                constant: 0,
                terms: BTreeMap::from([(slot, 1_i128)]),
            },
        );
    }
    let dnf = linear::dnf_pruned(&root, false, &substitution)?;
    let mut work = norn_core::TurnFuel::new(SOLVER_WORK_BUDGET);
    let mut all_infeasible = true;

    for disjunct in &dnf {
        match decide_and_extract_integer_witness(disjunct, names.len(), &bounds, &mut work)? {
            WitnessOutcome::Infeasible => {}
            WitnessOutcome::Open(witness) => {
                all_infeasible = false;
                if let Some(candidate) = witness {
                    let env: BTreeMap<String, i128> = names
                        .iter()
                        .enumerate()
                        .map(|(index, (sym, _))| {
                            (sym.clone(), candidate.get(index).copied().unwrap_or(0))
                        })
                        .collect();
                    let valid = assertions
                        .iter()
                        .all(|assertion| eval_formula(assertion, &env) == Some(true));
                    if valid {
                        return Ok(format_sat_output(&names, &env, output_kind));
                    }
                }
            }
        }
    }

    if all_infeasible {
        Ok("unsat".to_owned())
    } else {
        Err("in-process LIA witness not found".into())
    }
}
