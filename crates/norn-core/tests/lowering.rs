//! `norn_expr::lower_core` output admits and evaluates to the row semantics,
//! and constructs outside the fragment return explicit diagnostics.

use std::collections::BTreeMap;

use norn_core::{CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::lower_core::lower_core_source;
use norn_ir::v2::ty::CoreType;

use crate::programs::{dec, int, opt};

fn columns() -> BTreeMap<String, CoreType> {
    BTreeMap::from([
        ("a".to_owned(), int(-10, 10)),
        ("b".to_owned(), dec(2, "-100.00", "100.00", None)),
        ("c".to_owned(), opt(int(0, 9))),
    ])
}

fn run(source: &str, c: Value) -> Value {
    let lowered = lower_core_source(source, "root", &columns()).unwrap();
    let env = CoreEnv {
        aliases: BTreeMap::new(),
        budget: 10_000,
    };
    let core = admit_core(lowered.program, &env).unwrap();
    let params = vec![Value::Int(3), Value::Dec(Dec::parse("1.25").unwrap()), c];
    let inputs = ValidatedInputs::new(&core, params, BTreeMap::new()).unwrap();
    let EvalExit::Value(value) = eval(&core, &inputs).unwrap().exit else {
        panic!("{source} did not return a value");
    };
    assert!(core.range().contains(&value), "{source}");
    value
}

#[test]
fn lowered_rows_evaluate_exactly() {
    let some = |n| Value::Some(Box::new(Value::Int(n)));
    let rows = [
        (
            "root.a + root.b * 2",
            Value::None,
            Value::Dec(Dec::parse("5.50").unwrap()),
        ),
        ("root.c ?? 7", Value::None, Value::Int(7)),
        ("root.c ?? 7", some(4), Value::Int(4)),
        ("root.c == null", Value::None, Value::Bool(true)),
        ("root.c != null and root.a > 2", some(1), Value::Bool(true)),
        ("root.a > 5 ? root.a : null", Value::None, Value::None),
        (
            "not (root.b < 1.5) or false",
            Value::None,
            Value::Bool(false),
        ),
        ("-root.a * root.a", Value::None, Value::Int(-9)),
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
