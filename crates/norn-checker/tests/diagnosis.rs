//! DIAG-CORE-1, DIAG-REPAIR-1 and DIAG-UNKNOWN-1.
use norn_checker::consistency::diagnosis::{ChaseOracle, Declaration, Oracle, Verdict, diagnose};
use norn_checker::consistency::{
    Atom, ChaseBudget, Dependency, Egd, Fact, RuleOrigin, Term, Theory, Value,
};
use std::collections::BTreeSet;

fn declaration(index: usize) -> Declaration {
    let origin = RuleOrigin {
        artifact_id: Some("fixture".into()),
        pointer: format!("/declarations/{index}"),
    };
    let relation = format!("r{}", index / 2);
    let mut declaration = Declaration {
        origin: origin.clone(),
        theory: Theory::default(),
        facts: vec![],
    };
    if index < 6 && index % 2 == 1 {
        declaration.theory.dependencies.push(Dependency::Egd(Egd {
            id: format!("law{index}"),
            origin,
            body: vec![Atom {
                relation,
                terms: vec![Term::Var("x".into())],
            }],
            left: Term::Const("a".into()),
            right: Term::Const("b".into()),
        }));
    } else {
        declaration.facts.push(Fact {
            relation,
            values: vec![Value::Const("a".into())],
        });
    }
    declaration
}

struct Finite(Vec<BTreeSet<usize>>);
impl Oracle for Finite {
    type Unknown = ();
    fn check(&mut self, active: &BTreeSet<usize>) -> Verdict<()> {
        if self.0.iter().any(|core| core.is_subset(active)) {
            Verdict::Unsat
        } else {
            Verdict::Sat
        }
    }
}

fn exhaustive(
    oracle: &mut impl Oracle,
    count: usize,
    editable: &BTreeSet<usize>,
) -> (BTreeSet<BTreeSet<usize>>, BTreeSet<BTreeSet<usize>>) {
    let all: BTreeSet<_> = (0..count).collect();
    let mut cores = BTreeSet::new();
    let mut repairs = BTreeSet::new();
    for mask in 0..(1_usize << count) {
        let set: BTreeSet<_> = (0..count).filter(|i| mask & (1 << i) != 0).collect();
        if matches!(oracle.check(&set), Verdict::Unsat)
            && set.iter().all(|i| {
                let mut subset = set.clone();
                subset.remove(i);
                matches!(oracle.check(&subset), Verdict::Sat)
            })
        {
            cores.insert(set.clone());
        }
        let kept = all.difference(&set).copied().collect();
        if set.is_subset(editable)
            && matches!(oracle.check(&kept), Verdict::Sat)
            && set.iter().all(|i| {
                let mut restored: BTreeSet<_> = all.difference(&set).copied().collect();
                restored.insert(*i);
                matches!(oracle.check(&restored), Verdict::Unsat)
            })
        {
            repairs.insert(set);
        }
    }
    (cores, repairs)
}

#[test]
fn chase_matches_exhaustive_diagnosis() {
    let declarations: Vec<_> = (0..6).map(declaration).collect();
    let background = Declaration {
        origin: RuleOrigin::default(),
        theory: Theory::default(),
        facts: vec![],
    };
    let mut oracle = ChaseOracle {
        background: &background,
        declarations: &declarations,
        budget: ChaseBudget::default(),
    };
    crate::checker_fixture::hegel(64, |tc| {
        let editable = tc.draw(
            norn_testkit::hegel::generators::btree_sets(
                norn_testkit::hegel::generators::integers::<usize>().max_value(5),
            )
            .max_size(6),
        );
        let result = diagnose(&mut oracle, 6, &editable, 10_000).unwrap();
        assert_eq!(
            (result.cores, result.corrections),
            exhaustive(&mut oracle, 6, &editable)
        );
    });
}

/// Every oracle over four declarations is an antichain of non-empty minimal
/// cores (Dedekind M(4) = 168, less the antichain holding the empty set).
#[test]
fn every_conflict_antichain_matches_exhaustive() {
    let members =
        |mask: u8| -> BTreeSet<usize> { (0..4).filter(|i| mask & (1 << i) != 0).collect() };
    let masks: Vec<u8> = (1_u8..16).collect();
    let antichains: Vec<Vec<u8>> = (0_u16..(1 << masks.len()))
        .map(|family| {
            masks
                .iter()
                .enumerate()
                .filter(|(bit, _)| family & (1 << bit) != 0)
                .map(|(_, mask)| *mask)
                .collect::<Vec<u8>>()
        })
        .filter(|cores| {
            !cores.iter().any(|small| {
                cores
                    .iter()
                    .any(|large| small != large && small & large == *small)
            })
        })
        .collect();
    assert_eq!(antichains.len(), 167);
    norn_testkit::finite::check_property(&antichains, |cores| {
        for editable_mask in 0_u8..16 {
            let mut oracle = Finite(cores.iter().map(|mask| members(*mask)).collect());
            let editable = members(editable_mask);
            let result = diagnose(&mut oracle, 4, &editable, 10_000).unwrap();
            assert_eq!(
                (result.cores, result.corrections),
                exhaustive(&mut oracle, 4, &editable),
                "cores {cores:?} editable {editable:?}"
            );
        }
    });
}
