//! AGREEMENT-1: models against the evaluator, seeded mutants, and the corpora.
use super::agreement::{
    Comparison, Field, Model, Operator, Report, Shape, Verdict, check, check_with, decimal, model,
    rules, verdict,
};
use super::transition::Affine;
use super::translation_tests::{pinned_z3, run_z3};
use norn_ir::ArtifactEnvelope;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn decimals(names: &[&str], scale: u32) -> BTreeMap<String, Field> {
    names
        .iter()
        .map(|name| ((*name).to_owned(), Field::decimal(scale)))
        .collect()
}

fn modelled(source: &str, fields: &BTreeMap<String, Field>) -> Model {
    model(source, fields).unwrap_or_else(|reason| panic!("{source}: {reason}"))
}

fn affine(terms: &[(&str, i128)], constant: i128) -> Affine {
    Affine {
        constant,
        coefficients: terms
            .iter()
            .map(|(symbol, factor)| ((*symbol).to_owned(), *factor))
            .collect(),
    }
}

/// Seeded mutant: `<` modelled as `<=` and `>` as `>=`.
fn loosened(original: &Model) -> Option<Model> {
    let Shape::Predicate(comparisons) = &original.shape else {
        return None;
    };
    let mut changed = false;
    let comparisons: Vec<Comparison> = comparisons
        .iter()
        .map(|comparison| {
            let operator = match comparison.operator {
                Operator::Lt => Operator::Le,
                Operator::Gt => Operator::Ge,
                Operator::Eq | Operator::Ne | Operator::Le | Operator::Ge => comparison.operator,
            };
            changed = changed || operator != comparison.operator;
            Comparison {
                operator,
                ..comparison.clone()
            }
        })
        .collect();
    changed.then(|| Model {
        shape: Shape::Predicate(comparisons),
        ..original.clone()
    })
}

/// Seeded mutant: every literal read without its rescale to the common scale.
fn unscaled(original: &Model) -> Option<Model> {
    let factor = 10_i128.checked_pow(original.scale)?;
    let drop = |value: &Affine| Affine {
        constant: value.constant.checked_div(factor).unwrap_or_default(),
        coefficients: value.coefficients.clone(),
    };
    let shape = match &original.shape {
        Shape::Number(value) => Shape::Number(drop(value)),
        Shape::Predicate(comparisons) => Shape::Predicate(
            comparisons
                .iter()
                .map(|comparison| Comparison {
                    operator: comparison.operator,
                    left: drop(&comparison.left),
                    right: drop(&comparison.right),
                })
                .collect(),
        ),
    };
    (shape != original.shape).then(|| Model {
        shape,
        ..original.clone()
    })
}

fn caught(report: &Report) -> bool {
    !report.mismatches.is_empty()
}

#[test]
fn a_strict_comparison_agrees_through_its_boundary() {
    let fields = decimals(&["amount"], 2);
    let strict = modelled("self.amount < 1000", &fields);
    assert_eq!(
        strict.shape,
        Shape::Predicate(vec![Comparison {
            operator: Operator::Lt,
            left: affine(&[("s0", 1)], 0),
            right: affine(&[], 100_000),
        }])
    );
    let report = check(&strict);
    assert!(report.agrees(), "{report:?}");
    assert!(report.uncovered.is_empty(), "{report:?}");
    assert!(!report.solver);
}

#[test]
fn scale_cases_agree_or_have_no_model() {
    let cents = decimals(&["amount"], 2);
    for source in [
        "self.amount > 10.5",
        "self.amount >= 0 and self.amount <= 1",
        "self.amount - 0.01",
        "self.amount == 10.50",
    ] {
        let report = check(&modelled(source, &cents));
        assert!(report.agrees(), "{source}: {report:?}");
        assert!(report.uncovered.is_empty(), "{source}: {report:?}");
    }
    let count = BTreeMap::from([("count".to_owned(), Field::integer())]);
    let report = check(&modelled("input.count >= 3", &count));
    assert!(report.agrees(), "{report:?}");
    let mut mixed = decimals(&["a"], 2);
    mixed.insert("b".to_owned(), Field::decimal(3));
    for (source, fields) in [
        ("self.amount > 10.555", &cents),
        ("self.a < self.b", &mixed),
        ("self.amount * 2 > 1", &cents),
        ("self.amount > 1 or self.amount < 0", &cents),
        ("self.missing > 1", &cents),
        ("self.amount > input.amount", &cents),
    ] {
        assert!(model(source, fields).is_err(), "{source}");
    }
    assert_eq!(decimal(-5, 2), "-0.05");
    assert_eq!(decimal(0, 2), "0.00");
    assert_eq!(decimal(12_345, 0), "12345");
    assert_eq!(decimal(100_000, 2), "1000.00");
}

#[test]
fn decimal_overflow_fails_closed_and_never_rounds() {
    let cents = decimals(&["a", "b"], 2);
    for source in ["self.a + self.b", "self.a + self.b > 0", "self.a - self.b"] {
        let report = check(&modelled(source, &cents));
        assert!(report.mismatches.is_empty(), "{source}: {report:?}");
        assert!(report.fail_closed > 0, "{source}: {report:?}");
        assert!(report.agreed > 0, "{source}: {report:?}");
    }
    // Sums past the integer range stay inside the engine range: both evaluators are exact.
    let integers = BTreeMap::from([
        ("n".to_owned(), Field::integer()),
        ("m".to_owned(), Field::integer()),
    ]);
    let report = check(&modelled("self.n + self.m", &integers));
    assert!(report.agrees(), "{report:?}");
    assert_eq!(report.fail_closed, 0, "{report:?}");
}

const MUTATED: [&str; 4] = [
    "self.amount < 1000",
    "self.amount > 10.5",
    "self.net + self.tax > 0",
    "self.net - 0.01 < self.tax",
];

fn assert_mutants_caught(run: &mut dyn FnMut(&Model) -> Report) {
    let fields = decimals(&["amount", "net", "tax"], 2);
    for source in MUTATED {
        let original = modelled(source, &fields);
        assert!(run(&original).agrees(), "{source}");
        let strict = loosened(&original).unwrap_or_else(|| panic!("{source}: strict"));
        assert!(caught(&run(&strict)), "{source}: `<` modelled as `<=`");
    }
    for source in [
        "self.amount < 1000",
        "self.amount > 10.5",
        "self.net + 12.5",
        "self.net - 0.01 < self.tax",
    ] {
        let original = modelled(source, &fields);
        let dropped = unscaled(&original).unwrap_or_else(|| panic!("{source}: scaled"));
        assert!(caught(&run(&dropped)), "{source}: a dropped rescale");
    }
}

#[test]
fn seeded_mutants_are_caught() {
    assert_mutants_caught(&mut check);
}

#[test]
fn seeded_mutants_are_caught_with_z3() {
    let Some(z3) = pinned_z3() else {
        return;
    };
    let mut solver = |script: &str| run_z3(&z3, script);
    assert_mutants_caught(&mut |candidate| check_with(candidate, &mut solver));
}

#[test]
fn solver_inputs_reach_every_target_with_z3() {
    let Some(z3) = pinned_z3() else {
        return;
    };
    let mut solver = |script: &str| run_z3(&z3, script);
    let fields = decimals(&["amount", "net", "tax"], 2);
    for source in MUTATED
        .into_iter()
        .chain(["self.net + 12.5", "self.net - self.tax"])
    {
        let report = check_with(&modelled(source, &fields), &mut solver);
        assert!(report.solver, "{source}");
        assert!(report.agrees(), "{source}: {report:?}");
        assert!(report.unknown.is_empty(), "{source}: {report:?}");
        assert!(report.uncovered.is_empty(), "{source}: {report:?}");
    }
}

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn artifact_dirs(dir: &Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    for entry in entries {
        if entry.file_name().is_some_and(|name| name == "artifacts") {
            found.push(entry);
        } else {
            artifact_dirs(&entry, found);
        }
    }
}

fn artifacts_in(dir: &Path) -> Vec<ArtifactEnvelope> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("artifact dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(path).expect("artifact is readable");
            serde_json::from_str::<ArtifactEnvelope>(&text).ok()
        })
        .collect()
}

/// Every `artifacts` directory under `registry/` and `fixtures/`, each pooled with the
/// core artifacts it builds on, and the ids it declares itself.
pub(crate) fn corpus() -> Vec<(String, Vec<ArtifactEnvelope>, BTreeSet<String>)> {
    let root = workspace();
    // The base every directory is graded over: L1 core plus the L2 REA and
    // Place profiles that left it (decision 2026-11-29), so packs written
    // against the former core still resolve.
    let core: Vec<ArtifactEnvelope> = [
        "registry/core/artifacts",
        "registry/packs/rea/artifacts",
        "registry/packs/place/artifacts",
    ]
    .iter()
    .flat_map(|dir| artifacts_in(&root.join(dir)))
    .collect();
    let mut dirs = Vec::new();
    for top in ["registry", "fixtures"] {
        artifact_dirs(&root.join(top), &mut dirs);
    }
    dirs.into_iter()
        .map(|dir| {
            let own = artifacts_in(&dir);
            let ids: BTreeSet<String> = own.iter().map(|a| a.artifact_id.clone()).collect();
            let mut pool: Vec<ArtifactEnvelope> = core
                .iter()
                .filter(|artifact| !ids.contains(&artifact.artifact_id))
                .cloned()
                .collect();
            pool.extend(own);
            let name = dir
                .strip_prefix(&root)
                .unwrap_or(&dir)
                .display()
                .to_string();
            (name, pool, ids)
        })
        .collect()
}

#[test]
fn registry_and_fixture_rules_agree_with_the_evaluator() {
    let mut passed = Vec::new();
    let mut disagreed = Vec::new();
    let mut mutants = 0_usize;
    let mut escaped = Vec::new();
    for (dir, pool, ids) in corpus() {
        let declared = rules(&pool, &BTreeSet::new());
        for rule in declared
            .iter()
            .filter(|rule| ids.contains(&rule.artifact_id))
        {
            match verdict(rule) {
                Verdict::Passed { .. } => {}
                Verdict::Disagreed(found) => {
                    disagreed.push((dir.clone(), rule.artifact_id.clone(), found));
                    continue;
                }
                Verdict::NotModelled(_) => continue,
            }
            passed.push(format!("{dir}: {} {}", rule.artifact_id, rule.member));
            let fields = rule.fields.as_ref().expect("modelled rules have fields");
            for expression in &rule.expressions {
                let original = modelled(expression, fields);
                for mutant in [loosened(&original), unscaled(&original)]
                    .into_iter()
                    .flatten()
                {
                    mutants = mutants.saturating_add(1);
                    if !caught(&check(&mutant)) {
                        escaped.push((rule.artifact_id.clone(), mutant));
                    }
                }
            }
        }
    }
    assert!(disagreed.is_empty(), "{disagreed:#?}");
    assert!(escaped.is_empty(), "seeded mutants escaped: {escaped:#?}");
    assert!(passed.len() >= 3, "modelled rules: {passed:#?}");
    // The public corpus has one mutable comparison. The synthetic oracles
    // above exercise both mutation operators independently of that corpus.
    assert!(mutants > 0, "no mutants over {passed:#?}");
}

#[test]
fn the_expression_corpora_agree_with_the_evaluator() {
    let path = workspace().join("crates/norn-expr/tests/fixtures/zen_corpus.json");
    let text = std::fs::read_to_string(path).expect("zen corpus");
    let corpus: serde_json::Value = serde_json::from_str(&text).expect("zen corpus json");
    let mut constant = 0_usize;
    for case in corpus["cases"].as_array().expect("cases") {
        let Some(source) = case["expression"].as_str() else {
            continue;
        };
        if case["mode"] != "standard" {
            continue;
        }
        let Ok(found) = model(source, &BTreeMap::new()) else {
            continue;
        };
        let report = check(&found);
        assert!(report.agrees(), "{source}: {report:?}");
        constant = constant.saturating_add(1);
    }
    assert!(
        constant >= 10,
        "{constant} constant corpus expressions modelled"
    );
    // The numeric atoms and operators of norn-expr's generated corpus
    // (`generated_accepted_expressions_are_total_and_typed`).
    let atoms = ["self.price", "self.stock", "0", "-1.5"];
    let operators = ["+", "-", "==", "!=", "<", ">="];
    let fields = decimals(&["price", "stock"], 2);
    let mut generated = 0_usize;
    for left in atoms {
        for right in atoms {
            for operator in operators {
                let source = format!("({left}) {operator} ({right})");
                let report = check(&modelled(&source, &fields));
                assert!(report.agrees(), "{source}: {report:?}");
                generated = generated.saturating_add(1);
            }
        }
    }
    assert_eq!(generated, 96);
}
