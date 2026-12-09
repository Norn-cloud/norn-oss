//! Old algorithm is a test oracle only, never a production fallback.
#![allow(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "bounded regression fixtures"
)]

use super::*;

fn oracle(parents: &[Option<usize>]) -> BTreeSet<usize> {
    let mut cyclic = BTreeSet::new();
    for start in 0..parents.len() {
        let mut seen = BTreeSet::new();
        let mut current = start;
        while let Some(parent) = parents
            .get(current)
            .copied()
            .flatten()
            .filter(|parent| *parent < parents.len())
        {
            if parent == start {
                cyclic.insert(start);
                break;
            }
            if !seen.insert(parent) {
                break;
            }
            current = parent;
        }
    }
    cyclic
}

fn evaluate(
    parents: &[Option<usize>],
    budget: Budget,
) -> Result<(BTreeSet<usize>, Usage), Refusal> {
    let names: Vec<_> = (0..parents.len())
        .map(|index| ObjectTypeName(format!("test.N{index:04}")))
        .collect();
    let unknown = ObjectTypeName("test.Unknown".to_owned());
    let entries = names.iter().enumerate().map(|(index, name)| {
        (
            name,
            parents[index].map(|parent| names.get(parent).unwrap_or(&unknown)),
        )
    });
    let classification = classify(entries, budget)?;
    Ok((
        names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| classification.cyclic.contains(name).then_some(index))
            .collect(),
        classification.usage,
    ))
}

#[test]
fn every_small_single_parent_graph_matches_the_old_oracle() {
    for size in 0_usize..=4 {
        let radix = size + 2;
        for mut encoding in 0..radix.pow(u32::try_from(size).expect("small graph")) {
            let parents: Vec<_> = (0..size)
                .map(|_| {
                    let digit = encoding % radix;
                    encoding /= radix;
                    digit.checked_sub(1)
                })
                .collect();
            let stepped = evaluate(&parents, Budget::default())
                .expect("bounded graph")
                .0;
            assert_eq!(stepped, oracle(&parents), "{parents:?}");
            assert_eq!(stepped, executor_cycles(&parents), "{parents:?}");
        }
    }
}

/// The recursive `ancestor` pack, run whole by the same executor. It shares no
/// rule with the one-step program the checker iterates, so agreement here
/// checks two independent rule packs against each other and the Rust oracle.
fn executor_cycles(parents: &[Option<usize>]) -> BTreeSet<usize> {
    use norn_datalog::{ExecBudget, Facts, Value, overlap};

    let scope = Value::Scope(norn_ir::ScopeRef::default());
    let name = |index: usize| Value::Text(format!("test.N{index:04}"));
    let facts = Facts::from([(
        "extends".to_owned(),
        parents
            .iter()
            .enumerate()
            .filter_map(|(child, parent)| {
                let parent = parent.filter(|parent| *parent < parents.len())?;
                Some(vec![scope.clone(), name(child), name(parent)])
            })
            .collect(),
    )]);
    let result = norn_datalog::evaluate(
        &overlap::declared_metadata_v1(),
        &facts,
        norn_datalog::Budget::default(),
        ExecBudget::default(),
    )
    .expect("the admitted overlap pack evaluates");
    let mut ancestors = Vec::new();
    for child in 0..parents.len() {
        let mut current = child;
        let mut reached = BTreeSet::new();
        while let Some(parent) = parents
            .get(current)
            .copied()
            .flatten()
            .filter(|parent| *parent < parents.len())
        {
            if !reached.insert(parent) {
                break;
            }
            current = parent;
        }
        ancestors.extend(
            reached
                .into_iter()
                .map(|parent| vec![scope.clone(), name(child), name(parent)]),
        );
    }
    ancestors.sort_by_key(|tuple| format!("{tuple:?}"));
    let mut derived = result.tuples("ancestor").to_vec();
    derived.sort_by_key(|tuple| format!("{tuple:?}"));
    assert_eq!(derived, ancestors, "{parents:?}");
    assert_eq!(result.tuples("member_collision").len(), 0);
    assert_eq!(result.tuples("cardinality_widening").len(), 0);
    let cyclic = result.tuples("inheritance_cycle");
    (0..parents.len())
        .filter(|index| cyclic.contains(&vec![scope.clone(), name(*index)]))
        .collect()
}

#[test]
fn exact_resource_boundaries_are_admitted_and_each_exhaustion_refuses() {
    let parents = [Some(1), Some(0), Some(0), None, Some(9)];
    let (_, usage) = evaluate(&parents, Budget::default()).expect("baseline");
    let exact = Budget {
        types: parents.len(),
        text_bytes: usage.text_bytes,
        steps: usage.steps,
        facts: usage.facts,
        work: usage.work,
    };
    assert_eq!(evaluate(&parents, exact).expect("exact boundary").1, usage);
    for (dimension, budget) in [
        (
            "registered types",
            Budget {
                types: exact.types - 1,
                ..exact
            },
        ),
        (
            "text bytes",
            Budget {
                text_bytes: exact.text_bytes - 1,
                ..exact
            },
        ),
        (
            "frontier steps",
            Budget {
                steps: exact.steps - 1,
                ..exact
            },
        ),
        (
            "materialized facts",
            Budget {
                facts: exact.facts - 1,
                ..exact
            },
        ),
        (
            "work",
            Budget {
                work: exact.work - 1,
                ..exact
            },
        ),
    ] {
        assert_eq!(
            evaluate(&parents, budget)
                .expect_err("must refuse, without partial classification")
                .dimension,
            dimension
        );
    }
}

#[test]
fn step_program_is_pure_norn_datalog_and_fixed() {
    let source = include_str!("../inheritance.rs").to_ascii_lowercase();
    for forbidden in ["ascent", "instant", "web_time", "run_timeout"] {
        assert!(!source.contains(forbidden), "{forbidden}");
    }
    let step = Step::new();
    let plan = norn_datalog::validate(&step.program, ADMISSION).expect("admitted step program");
    assert!(plan.groups.iter().all(|group| !group.recursive));
    assert!(step.program.rules.iter().any(|r| r.id == CYCLE_RULE_ID));
    assert_eq!(step.run(3, 2, 3), Ok((true, Some(3))));
    assert_eq!(step.run(1, 2, 3), Ok((false, Some(3))));
}
