use norn_ir::v2::core::Block;
use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ValueId};
use norn_ir::v2::matching::{Arm, Exhaustiveness, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_match::{
    DEFAULT_BUDGET, DEFAULT_MAX_NODES, MatchError, Value, analyze_match, compile_match, eval_match,
    find_overlaps,
};

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn table(policy: HitPolicyV3, columns: Vec<CoreType>, rows: Vec<Vec<Pat>>) -> Outcome<MatchTable> {
    let mut arms = IdxVec::new();
    for pats in rows {
        arms.push(Arm {
            pats,
            guard: None,
            body: Block {
                lets: Vec::new(),
                result: ValueId::from_raw(0),
            },
        })?;
    }
    Ok(MatchTable {
        hit_policy: policy,
        columns,
        arms,
    })
}

fn variants() -> CoreType {
    CoreType::Enum {
        values: ["a", "b", "c"].map(String::from).into_iter().collect(),
    }
}

fn one(name: &str) -> Pat {
    Pat::EnumIn {
        values: [name.to_owned()].into_iter().collect(),
    }
}

fn check(t: &MatchTable, cases: impl IntoIterator<Item = (Vec<Value>, u32)>) -> Outcome {
    let report = analyze_match(t, DEFAULT_BUDGET)?;
    assert_eq!(report.exhaustiveness, Exhaustiveness::Exhaustive);
    assert!(matches!(
        compile_match(t, 0),
        Err(MatchError::TooLarge { bound: 0 })
    ));
    let tree = compile_match(t, DEFAULT_MAX_NODES)?;
    assert!((1..=DEFAULT_MAX_NODES).contains(&tree.node_count()));
    for (row, expected) in cases {
        assert_eq!(
            eval_match(&tree, &row, |_| false)?,
            Some(ArmId::from_raw(expected)),
            "wrong route for {row:?}"
        );
    }
    Ok(())
}

#[test]
fn enum_routing() -> Outcome {
    let t = table(
        HitPolicyV3::Unique,
        vec![variants(), CoreType::Bool],
        vec![
            vec![one("a"), Pat::Bool { value: false }],
            vec![one("a"), Pat::Bool { value: true }],
            vec![one("b"), Pat::Wild],
            vec![one("c"), Pat::Wild],
        ],
    )?;
    let none: Vec<[ArmId; 2]> = Vec::new();
    assert_eq!(analyze_match(&t, DEFAULT_BUDGET)?.overlaps, none);
    assert_eq!(find_overlaps(&t, DEFAULT_BUDGET)?, none);
    check(
        &t,
        [("a", 0, 1), ("b", 2, 2), ("c", 3, 3)]
            .into_iter()
            .flat_map(|(name, low, high)| {
                [(false, low), (true, high)]
                    .map(|(bit, id)| (vec![Value::Enum(name.to_owned()), Value::Bool(bit)], id))
            }),
    )
}

#[test]
fn priority() -> Outcome {
    let t = table(
        HitPolicyV3::First,
        vec![CoreType::Bool],
        vec![vec![Pat::Wild], vec![Pat::Bool { value: true }]],
    )?;
    assert_eq!(
        find_overlaps(&t, DEFAULT_BUDGET)?,
        vec![[ArmId::from_raw(0), ArmId::from_raw(1)]],
        "shadowed arm omitted"
    );
    check(&t, [false, true].map(|bit| (vec![Value::Bool(bit)], 0)))
}

#[test]
fn interval_default() -> Outcome {
    let t = table(
        HitPolicyV3::First,
        vec![CoreType::Int(IntRange { lo: -3, hi: 3 })],
        vec![
            vec![Pat::IntRange(IntRange { lo: -2, hi: 1 })],
            vec![Pat::Wild],
        ],
    )?;
    check(
        &t,
        (-3..=3).map(|x| (vec![Value::Int(x)], u32::from(!(-2..=1).contains(&x)))),
    )
}

#[test]
fn missing_variant() -> Outcome {
    let t = table(
        HitPolicyV3::Unique,
        vec![variants()],
        vec![vec![one("a")], vec![one("b")]],
    )?;
    assert_eq!(
        analyze_match(&t, DEFAULT_BUDGET)?.exhaustiveness,
        Exhaustiveness::Missing {
            rows: vec![vec![one("c")]],
        },
        "missing variant omitted"
    );
    assert_eq!(
        eval_match(
            &compile_match(&t, DEFAULT_MAX_NODES)?,
            &[Value::Enum("c".into())],
            |_| false
        )?,
        None
    );
    Ok(())
}
