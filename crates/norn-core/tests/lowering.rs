//! `lower_core` output reads `root.*` paths, evaluates to the row semantics and refuses the rest.

use std::collections::BTreeMap;

use norn_core::{Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::lower_core::lower_core_source;
use norn_ir::v2::ty::CoreType;

use crate::cases::env;
use crate::programs::{dec, int, opt, path};

fn columns() -> BTreeMap<String, CoreType> {
    BTreeMap::from([
        ("a".to_owned(), int(-10, 10)),
        ("b".to_owned(), dec(2, "-100.00", "100.00", None)),
        ("c".to_owned(), opt(int(0, 9))),
    ])
}

fn run(source: &str, c: Option<i64>) -> Value {
    let lowered = lower_core_source(source, "root", &columns()).unwrap();
    let core = admit_core(lowered.program, &env(10_000)).unwrap();
    let present = [
        ("a", Value::Int(3)),
        ("b", Value::Dec(Dec::parse("1.25").unwrap())),
    ];
    let mut reads: BTreeMap<_, _> = present.map(|(at, x)| (path("root", &[], at), x)).into();
    if let Some(n) = c {
        reads.insert(path("root", &[], "c"), Value::Int(n));
    }
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).unwrap();
    let EvalExit::Value(value) = eval(&core, &inputs).unwrap().exit else {
        panic!("{source} did not return a value");
    };
    assert!(core.range().contains(&value), "{source}");
    value
}

#[test]
fn lowered_rows_evaluate_exactly() {
    let rows = [
        (
            "root.a + root.b * 2",
            None,
            Value::Dec(Dec::parse("5.50").unwrap()),
        ),
        ("root.c ?? 7", None, Value::Int(7)),
        ("root.c ?? 7", Some(4), Value::Int(4)),
        ("root.c == null", None, Value::Bool(true)),
        ("root.c != null and root.a > 2", Some(1), Value::Bool(true)),
        ("root.a > 5 ? root.a : null", None, Value::None),
        ("not (root.b < 1.5) or false", None, Value::Bool(false)),
        ("-root.a * root.a", None, Value::Int(-9)),
    ];
    for (source, c, want) in rows {
        assert_eq!(run(source, c), want, "{source}");
    }
}

#[test]
fn constructs_outside_the_fragment_are_unsupported() {
    let rows = [
        ("root.a / 2", "construct"),
        ("root.z + 1", "column"),
        ("null", "null"),
        ("root.a + 'x'", "operand-types"),
        ("root.a < null", "null-compare"),
        ("root.a +", "syntax"),
    ];
    for (source, construct) in rows {
        let error = lower_core_source(source, "root", &columns()).unwrap_err();
        assert_eq!(error.construct, construct, "{source}: {error}");
    }
}
