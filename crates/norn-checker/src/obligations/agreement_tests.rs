//! AGREEMENT-1: models against the evaluator, seeded mutants, and the corpora.
use super::agreement::{
    ENGINE_LIMIT, Field, INTEGER_LIMIT, Model, Modelled, Operator, Report, RuleExpression, Shape,
    Verdict, check, check_with, decimal, model, rules, verdict,
};
use super::transition::Affine;
use norn_core::lower_core::lower_core as lower_row;
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::row::{RowArithmetic as Arith, RowComparison as Cmp, RowExpr as Expr};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, Decimal};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
fn field_type(field: Field) -> CoreType {
    let raw = if field.scale == 0 && field.limit == INTEGER_LIMIT {
        serde_json::json!({"kind": "int", "lo": "-9223372036854775808", "hi": "9223372036854775807"})
    } else {
        let hi = decimal(ENGINE_LIMIT, field.scale);
        serde_json::json!({"kind": "decimal", "scale": field.scale, "lo": format!("-{hi}"), "hi": hi})
    };
    serde_json::from_value(raw).expect("core type")
}
fn parse_expr(tokens: &[&str], pos: &mut usize, min_bp: u8) -> Option<Expr> {
    let tok = *tokens.get(*pos)?;
    *pos = pos.checked_add(1)?;
    let mut lhs = match tok {
        "(" => {
            let inner = parse_expr(tokens, pos, 0)?;
            (*tokens.get(*pos)? == ")").then_some(())?;
            *pos = pos.checked_add(1)?;
            inner
        }
        "not" => Expr::Not(Box::new(parse_expr(tokens, pos, 3)?)),
        "-" => Expr::Negate(Box::new(parse_expr(tokens, pos, 6)?)),
        "true" => Expr::Bool(true),
        "false" => Expr::Bool(false),
        other => match other.split_once('.') {
            Some(("self" | "input", prop)) => Expr::Column(prop.to_owned()),
            Some(_) | None => Expr::Number(Decimal::parse(other).ok()?),
        },
    };
    while let Some(&op) = tokens.get(*pos) {
        type Build = fn(Box<Expr>, Box<Expr>) -> Expr;
        let (bp, build): (u8, Build) = match op {
            "or" => (1, Expr::Or),
            "and" => (2, Expr::And),
            "==" => (3, |lh, rh| Expr::Compare(Cmp::Equal, lh, rh)),
            "!=" => (3, |lh, rh| Expr::Compare(Cmp::NotEqual, lh, rh)),
            "<" => (3, |lh, rh| Expr::Compare(Cmp::Less, lh, rh)),
            "<=" => (3, |lh, rh| Expr::Compare(Cmp::LessOrEqual, lh, rh)),
            ">" => (3, |lh, rh| Expr::Compare(Cmp::Greater, lh, rh)),
            ">=" => (3, |lh, rh| Expr::Compare(Cmp::GreaterOrEqual, lh, rh)),
            "+" => (4, |lh, rh| Expr::Arithmetic(Arith::Add, lh, rh)),
            "-" => (4, |lh, rh| Expr::Arithmetic(Arith::Subtract, lh, rh)),
            "*" => (5, |lh, rh| Expr::Arithmetic(Arith::Multiply, lh, rh)),
            _ => break,
        };
        if bp < min_bp {
            break;
        }
        *pos = pos.checked_add(1)?;
        let rhs = Box::new(parse_expr(tokens, pos, bp.saturating_add(1))?);
        lhs = build(Box::new(lhs), rhs);
    }
    Some(lhs)
}
fn lower_core(source: &str, fields: &BTreeMap<String, Field>) -> Option<CoreProgram> {
    let pat = r"^\s*((?:self|input)\.[A-Za-z_][A-Za-z_0-9]*|==|!=|<=|>=|[()+*<>-]|[0-9]+(?:\.[0-9]+)?\b|(?:and|or|not|true|false)\b)";
    let lex = regex_lite::Regex::new(pat).expect("lexer");
    let (mut rest, mut tokens) = (source, Vec::new());
    while !rest.trim().is_empty() {
        let cap = lex.captures(rest)?;
        tokens.push(cap.get(1)?.as_str());
        rest = rest.get(cap.get(0)?.end()..)?;
    }
    let has_inp = tokens.iter().any(|tok| tok.starts_with("input."));
    (!has_inp || !tokens.iter().any(|tok| tok.starts_with("self."))).then_some(())?;
    let alias = if has_inp { "input" } else { "self" };
    let mut pos = 0_usize;
    let expr = parse_expr(&tokens, &mut pos, 0)?;
    (pos == tokens.len()).then_some(())?;
    let cols = fields
        .iter()
        .map(|(ky, fl)| (ky.clone(), field_type(*fl)))
        .collect();
    lower_row(&expr, alias, &cols).ok().map(|out| out.program)
}
fn decimals(names: &[&str], scale: u32) -> BTreeMap<String, Field> {
    names
        .iter()
        .map(|nm| ((*nm).to_owned(), Field::decimal(scale)))
        .collect()
}
fn program_of(source: &str, fields: &BTreeMap<String, Field>) -> CoreProgram {
    lower_core(source, fields).unwrap_or_else(|| panic!("lower failed: {source}"))
}
fn modelled(source: &str, fields: &BTreeMap<String, Field>) -> Model {
    model(&program_of(source, fields), fields).unwrap_or_else(|err| panic!("{source}: {err}"))
}
/// Seeded mutant: `<` modelled as `<=` and `>` as `>=`.
fn loosened(original: &Model) -> Option<Model> {
    let mut mutant = original.clone();
    let Shape::Predicate(cmps) = &mut mutant.shape else {
        return None;
    };
    for cmp in cmps {
        cmp.operator = match cmp.operator {
            Operator::Lt => Operator::Le,
            Operator::Gt => Operator::Ge,
            Operator::Eq | Operator::Ne | Operator::Le | Operator::Ge => cmp.operator,
        };
    }
    (mutant.shape != original.shape).then_some(mutant)
}
/// Seeded mutant: every literal read without its rescale to the common scale.
fn unscaled(original: &Model) -> Option<Model> {
    let factor = 10_i128.checked_pow(original.scale)?;
    let strip = |tm: &mut Affine| tm.constant = tm.constant.checked_div(factor).unwrap_or_default();
    let mut mutant = original.clone();
    match &mut mutant.shape {
        Shape::Number(value) => strip(value),
        Shape::Predicate(cmps) => cmps.iter_mut().for_each(|cmp| {
            strip(&mut cmp.left);
            strip(&mut cmp.right);
        }),
    }
    (mutant.shape != original.shape).then_some(mutant)
}

const MUTATED: [&str; 4] = [
    "self.amount < 1000",
    "self.amount > 10.5",
    "self.net + self.tax > 0",
    "self.net - 0.01 < self.tax",
];
fn assert_mutants_caught(run: &mut dyn FnMut(&Model) -> Report) {
    let fields = decimals(&["amount", "net", "tax"], 2);
    let raw = include_str!("../../tests/fixtures/value-guards.json");
    let mut guards: BTreeMap<String, Vec<CoreProgram>> = serde_json::from_str(raw).expect("guards");
    let guard = guards.get_mut("bounds").and_then(Vec::pop).expect("strict");
    let typed = RuleExpression::program(guard).model(&fields).expect("ok");
    let strict = MUTATED.map(|source| modelled(source, &fields));
    let extra = modelled("self.net + 12.5", &fields);
    for orig in strict.iter().chain([&typed, &extra]) {
        assert!(run(orig).agrees(), "{orig:?}");
        if orig != &extra {
            assert_ne!(run(&loosened(orig).expect("strict")).mismatches.len(), 0);
        }
        match unscaled(orig) {
            Some(mutant) => assert_ne!(run(&mutant).mismatches.len(), 0),
            None => assert_eq!(orig, &strict[2]),
        }
    }
}
#[test]
fn seeded_mutants_are_caught_with_z3() {
    let Some(z3) = pinned_z3() else {
        return;
    };
    let mut solver = |script: &str| run_z3(&z3, script);
    assert_mutants_caught(&mut |candidate| check_with(candidate, &mut solver));
    let fields = decimals(&["amount", "net", "tax"], 2);
    let more = ["self.net + 12.5", "self.net - self.tax"];
    norn_testkit::finite::check_property(MUTATED.into_iter().chain(more), |src| {
        let rep = check_with(&modelled(src, &fields), &mut solver);
        let ok = rep.solver && rep.agrees() && rep.unknown.is_empty() && rep.uncovered.is_empty();
        assert!(ok, "{src}: {rep:?}");
    });
}
fn read_sorted(dir: &Path) -> Vec<PathBuf> {
    let rd = std::fs::read_dir(dir).expect("dir");
    let mut out: Vec<_> = rd.map(|ent| ent.expect("e").path()).collect();
    out.sort();
    out
}
fn load_artifacts(dir: &Path) -> Vec<ArtifactEnvelope> {
    let mut out = Vec::new();
    for path in read_sorted(dir) {
        if path.extension().is_some_and(|ext| ext == "json")
            && let Ok(env) = serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
        {
            out.push(env);
        }
    }
    out
}
/// Every `artifacts` dir under `registry/` and `fixtures/`, pooled with core artifacts.
pub(crate) fn corpus() -> Vec<(String, Vec<ArtifactEnvelope>, BTreeSet<String>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut core = load_artifacts(&root.join("registry/core/artifacts"));
    core.extend(load_artifacts(&root.join("registry/packs/rea/artifacts")));
    core.extend(load_artifacts(&root.join("registry/packs/place/artifacts")));
    let mut stack = vec![root.join("fixtures"), root.join("registry")];
    let mut out = Vec::new();
    while let Some(dir) = stack.pop() {
        if dir.file_name().is_some_and(|name| name == "artifacts") {
            let own = load_artifacts(&dir);
            let ids: BTreeSet<_> = own.iter().map(|art| art.artifact_id.clone()).collect();
            let mut pool = core.clone();
            pool.retain(|art| !ids.contains(&art.artifact_id));
            pool.extend(own);
            let rel = dir.strip_prefix(&root).unwrap_or(&dir);
            out.push((rel.display().to_string(), pool, ids));
        } else {
            let mut subs = read_sorted(&dir);
            subs.retain(|path| path.is_dir());
            stack.extend(subs.into_iter().rev());
        }
    }
    out
}
#[test]
fn registry_and_fixture_rules_agree_with_the_evaluator() {
    let (mut passed, mut bad, mut mutants) = (0_usize, Vec::new(), 0_usize);
    norn_testkit::finite::check_property(corpus(), |(dir, pool, ids)| {
        let mut own = rules(&pool, &BTreeSet::new());
        own.retain(|ru| ids.contains(&ru.artifact_id));
        for rule in own {
            match verdict(&rule) {
                Verdict::Passed { .. } => passed = passed.saturating_add(1),
                Verdict::Disagreed(found) => {
                    bad.push(format!("{dir}: {} {found:?}", rule.artifact_id));
                    continue;
                }
                Verdict::NotModelled(_) => continue,
            }
            let fields = rule.fields.as_ref().expect("fields");
            for expr in &rule.expressions {
                let orig = expr.model(fields).expect("model");
                for mutant in [loosened(&orig), unscaled(&orig)].into_iter().flatten() {
                    mutants = mutants.saturating_add(1);
                    if check(&mutant).mismatches.is_empty() {
                        bad.push(format!("escaped {}", rule.artifact_id));
                    }
                }
            }
        }
    });
    assert!(bad.is_empty() && passed >= 3 && mutants > 0, "{bad:#?}");
}
#[test]
fn the_expression_corpora_agree_with_the_evaluator() {
    let text = include_str!("../../../norn-expr/tests/fixtures/zen_corpus.json");
    let corpus: serde_json::Value = serde_json::from_str(text).expect("zen json");
    let (mut int_cmp, mut frac_pred, mut frac_num, mut rej_core, mut unsup) =
        (0_usize, 0_usize, 0_usize, 0_usize, 0_usize);
    let (empty_fields, empty) = (BTreeMap::new(), BTreeMap::new());
    norn_testkit::finite::check_property(corpus["cases"].as_array().expect("cases"), |case| {
        let (mode, expr) = (case["mode"].as_str(), case["expression"].as_str());
        let Some(src) = expr.filter(|_| mode == Some("standard")) else {
            return;
        };
        match lower_core(src, &empty_fields).map(|prog| model(&prog, &empty_fields)) {
            None => unsup = unsup.saturating_add(1),
            Some(Err(_)) => rej_core = rej_core.saturating_add(1),
            Some(Ok(found)) => {
                assert!(check(&found).agrees(), "{src}");
                match (found.scale, &found.shape) {
                    (0, Shape::Predicate(_)) => int_cmp = int_cmp.saturating_add(1),
                    (_, Shape::Predicate(_)) => frac_pred = frac_pred.saturating_add(1),
                    (_, Shape::Number(_)) => frac_num = frac_num.saturating_add(1),
                }
                let out = &case["output"];
                match found.value(&empty).expect("const") {
                    Modelled::Bool(flag) => assert_eq!(out.as_bool(), Some(flag)),
                    Modelled::Number(val) => assert_eq!(decimal(val, found.scale), out.to_string()),
                }
            }
        }
    });
    let tot = int_cmp.saturating_add(frac_pred).saturating_add(frac_num);
    assert_eq!([int_cmp, frac_pred, frac_num, tot], [37, 2, 2, 41]);
    let all = tot.saturating_add(rej_core).saturating_add(unsup);
    assert_eq!([rej_core, unsup, all], [20, 550, 611]);
    let fields = decimals(&["price", "stock"], 2);
    let (mut numeric, mut predicate) = (0_usize, 0_usize);
    for left in ["self.price", "self.stock", "0", "-1.5"] {
        for right in ["self.price", "self.stock", "0", "-1.5"] {
            for op in ["+", "-", "==", "!=", "<", ">="] {
                let found = modelled(&format!("({left}) {op} ({right})"), &fields);
                assert!(check(&found).agrees());
                match (matches!(op, "+" | "-"), &found.shape) {
                    (true, Shape::Number(_)) => numeric = numeric.saturating_add(1),
                    (false, Shape::Predicate(_)) => predicate = predicate.saturating_add(1),
                    (true, Shape::Predicate(_)) | (false, Shape::Number(_)) => panic!("shape {op}"),
                }
            }
        }
    }
    let total_m = numeric.saturating_add(predicate);
    assert_eq!([numeric, predicate, total_m], [32, 64, 96]);
}

fn pinned_z3() -> Option<String> {
    std::env::var("NORN_Z3")
        .ok()
        .filter(|path| !path.is_empty())
}

#[allow(
    clippy::disallowed_methods,
    reason = "the pinned solver runs as a child process"
)]
fn run_z3(z3: &str, script: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("norn-agreement-{}.smt2", std::process::id()));
    std::fs::write(&path, script).map_err(|error| error.to_string())?;
    let output = std::process::Command::new(z3).arg(&path).output();
    std::fs::remove_file(&path).map_err(|error| error.to_string())?;
    let output = output.map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
