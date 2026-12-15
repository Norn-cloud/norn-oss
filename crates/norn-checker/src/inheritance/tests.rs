#![allow(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "bounded regression fixtures"
)]
use super::*;
fn oracle(parents: &[Option<usize>]) -> BTreeSet<usize> {
    let parent = |node: usize| parents.get(node).copied().flatten();
    (0..parents.len())
        .filter(|&start| {
            std::iter::successors(parent(start), |&node| parent(node))
                .take(parents.len())
                .any(|node| node == start)
        })
        .collect()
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
    norn_testkit::finite::check_property(0_usize..=4, |size| {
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
    });
}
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
fn cycle_rule_id_matches_registered_datalog_program() {
    let program = norn_datalog::overlap::registered_inheritance_step_v1();
    let ids: Vec<&str> = program
        .rules
        .iter()
        .filter(|rule| {
            rule.head.predicate == "inheritance_cycle"
                && rule.mode == norn_datalog::Mode::Validation
        })
        .map(|rule| rule.id.as_str())
        .collect();
    assert_eq!(ids, vec![CYCLE_RULE_ID]);
}
