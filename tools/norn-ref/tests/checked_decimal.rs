mod finite;

use norn_ref::execute;
use serde_json::{Value, json};

const MAX96: &str = "79228162514264337593543950335";
const MIN96: &str = "-79228162514264337593543950335";
const MAX1: &str = "7922816251426433759354395033.5";
const MIN1: &str = "-7922816251426433759354395033.5";
const MAX2: &str = "792281625142643375935439503.35";
const MIN2: &str = "-792281625142643375935439503.35";
const MAX14: &str = "792281625142643.37593543950335";
const MIN14: &str = "-792281625142643.37593543950335";
const MAX28: &str = "7.9228162514264337593543950335";
const MIN28: &str = "-7.9228162514264337593543950335";
const ZERO28: &str = "0.0000000000000000000000000000";
const ONE28: &str = "1.0000000000000000000000000000";
const TWO28: &str = "2.0000000000000000000000000000";
const NEG_TWO28: &str = "-2.0000000000000000000000000000";
const HALF28: &str = "0.5000000000000000000000000000";
const ULP28: &str = "0.0000000000000000000000000001";
const MAX28_M1: &str = "7.9228162514264337593543950334";
const HALF_MAX28_LO: &str = "3.9614081257132168796771975167";
const HALF_MAX28_HI: &str = "3.9614081257132168796771975168";
const NEG_HALF_MAX28_LO: &str = "-3.9614081257132168796771975168";
const NEG_HALF_MAX28_HI: &str = "-3.9614081257132168796771975167";
const MAX1_M1: &str = "7922816251426433759354395033.4";
const NEAR_MAX2_OK: &str = "784358808891216942176085108.32";
const NEAR_MAX2_OVER: &str = "784358808891216942176085108.33";
const NEAR_MAX1_OK: &str = "5545971375998503631548076523.4";
const NEAR_MAX1_OVER: &str = "5545971375998503631548076523.5";

fn dec_ty(scale: u8, lo: &str, hi: &str) -> Value {
    json!({"kind": "decimal", "scale": scale, "lo": lo, "hi": hi})
}

fn qty_ty(scale: u8, lo: &str, hi: &str, code: &str) -> Value {
    json!({
        "kind": "quantity",
        "amount": {"scale": scale, "lo": lo, "hi": hi},
        "unit": {"system": "ucum", "code": code}
    })
}

fn int_ty() -> Value {
    json!({"kind": "int", "lo": i64::MIN.to_string(), "hi": i64::MAX.to_string()})
}

fn opt_ty(inner: &Value) -> Value {
    json!({"kind": "option", "inner": inner})
}

fn list_ty(elem: &Value, max_len: u32) -> Value {
    json!({"kind": "list", "elem": elem, "maxLen": max_len})
}

fn bin_req(fun: &str, tys: [&Value; 3], a: Value, b: Value) -> Value {
    let [a_ty, b_ty, out_ty] = tys;
    json!({
        "program": {
            "params": [{"name": "a", "ty": a_ty}, {"name": "b", "ty": b_ty}],
            "body": {
                "lets": [
                    {"id": 0, "ty": a_ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": b_ty, "op": {"kind": "param", "param": 1}},
                    {"id": 2, "ty": out_ty, "op": {"kind": "bin", "fun": fun, "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        },
        "input": {"a": a, "b": b}
    })
}

fn eval_ok(req: &Value) -> Value {
    execute("eval-program", req).unwrap()["value"].clone()
}

fn eval_err(req: &Value) -> String {
    execute("eval-program", req).unwrap_err().code().to_owned()
}

#[test]
fn try_mul_covers_96bit_boundaries_scales_units_and_invalid_shapes() {
    let i64_ty = int_ty();
    let d0 = dec_ty(0, MIN96, MAX96);
    let d0_narrow = dec_ty(0, "0", "10");
    let d2 = dec_ty(2, "-100.00", "100.00");
    let d4 = dec_ty(4, "-10000.0000", "10000.0000");
    let d14 = dec_ty(14, MIN14, MAX14);
    let d15 = dec_ty(15, "-1.000000000000000", "1.000000000000000");
    let d28 = dec_ty(28, MIN28, MAX28);
    let kg2 = qty_ty(2, "-100.00", "100.00", "kg");
    let kg4 = qty_ty(4, "-10000.0000", "10000.0000", "kg");
    let g4 = qty_ty(4, "-10000.0000", "10000.0000", "g");
    let opt_d0 = opt_ty(&d0);
    let opt_d0_narrow = opt_ty(&d0_narrow);
    let opt_d2 = opt_ty(&d2);
    let opt_d4 = opt_ty(&d4);
    let opt_d28 = opt_ty(&d28);
    let opt_kg4 = opt_ty(&kg4);
    let opt_g4 = opt_ty(&g4);
    let opt_i64 = opt_ty(&i64_ty);

    let ok_cases = [
        (
            [&d0, &d0, &opt_d0],
            "281474976710655",
            "281474976710657",
            json!(MAX96),
        ),
        (
            [&d0, &d0, &opt_d0],
            "-281474976710655",
            "281474976710657",
            json!(MIN96),
        ),
        (
            [&d0, &d0, &opt_d0],
            "281474976710656",
            "281474976710656",
            Value::Null,
        ),
        (
            [&d0, &d0, &opt_d0],
            "-281474976710656",
            "281474976710656",
            Value::Null,
        ),
        ([&d0, &d0, &opt_d0], MAX96, MAX96, Value::Null),
        (
            [&d0, &d0, &opt_d0_narrow],
            "281474976710656",
            "281474976710656",
            Value::Null,
        ),
        (
            [&d14, &d14, &opt_d28],
            "2.81474976710655",
            "2.81474976710657",
            json!(MAX28),
        ),
        (
            [&d14, &d14, &opt_d28],
            "2.81474976710656",
            "2.81474976710656",
            Value::Null,
        ),
        ([&d28, &d0, &opt_d28], MAX28, "1", json!(MAX28)),
        ([&d28, &d0, &opt_d28], MAX28, "0", json!(ZERO28)),
        ([&d28, &d0, &opt_d28], MAX28, "2", Value::Null),
        ([&kg2, &d2, &opt_kg4], "2.50", "3.00", json!("7.5000")),
        ([&d2, &kg2, &opt_kg4], "-2.50", "3.00", json!("-7.5000")),
    ];
    finite::check_property(ok_cases, |(tys, a, b, want)| {
        let req = bin_req("try-mul", tys, json!(a), json!(b));
        assert_eq!(eval_ok(&req), want);
    });

    let bad_shapes = [
        ([&i64_ty, &i64_ty, &opt_d0], json!(2), json!(3)),
        ([&d2, &i64_ty, &opt_d2], json!("1.00"), json!(2)),
        ([&i64_ty, &d2, &opt_d2], json!(2), json!("1.00")),
        ([&d2, &d2, &d4], json!("1.00"), json!("2.00")),
        ([&d0, &d0, &opt_i64], json!("2"), json!("3")),
        (
            [&d15, &d14, &opt_d28],
            json!("1.000000000000000"),
            json!("1.00000000000000"),
        ),
        ([&kg2, &kg2, &opt_kg4], json!("1.00"), json!("2.00")),
        ([&kg2, &d2, &opt_d4], json!("1.00"), json!("2.00")),
        ([&kg2, &d2, &opt_g4], json!("1.00"), json!("2.00")),
    ];
    finite::check_property(bad_shapes, |(tys, a, b)| {
        let req = bin_req("try-mul", tys, a, b);
        assert_eq!(eval_err(&req), "type");
    });

    let dormant_bad = json!({
        "program": {
            "params": [{"name": "a", "ty": &i64_ty}, {"name": "b", "ty": &d0}],
            "body": {
                "lets": [
                    {"id": 0, "ty": &i64_ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": &d0, "op": {"kind": "param", "param": 1}},
                    {
                        "id": 2,
                        "ty": {"kind": "bool"},
                        "op": {"kind": "const", "value": {"kind": "bool", "value": false}}
                    },
                    {
                        "id": 3,
                        "ty": &opt_d0,
                        "op": {
                            "kind": "if",
                            "cond": 2,
                            "then": {
                                "lets": [{
                                    "id": 4,
                                    "ty": &opt_d0,
                                    "op": {"kind": "bin", "fun": "try-mul", "lhs": 0, "rhs": 1}
                                }],
                                "result": 4
                            },
                            "otherwise": {
                                "lets": [{
                                    "id": 5,
                                    "ty": &opt_d0,
                                    "op": {"kind": "const", "value": {"kind": "none"}}
                                }],
                                "result": 5
                            }
                        }
                    }
                ],
                "result": 3
            }
        },
        "input": {"a": 1, "b": "2"}
    });
    assert_eq!(eval_err(&dormant_bad), "type");
}

#[test]
fn nearest_quotients_covers_ties_zero_divisor_units_scale28_and_refusals() {
    let i64_ty = int_ty();
    let d0 = dec_ty(0, MIN96, MAX96);
    let d1 = dec_ty(1, MIN1, MAX1);
    let d2 = dec_ty(2, MIN2, MAX2);
    let d28 = dec_ty(28, MIN28, MAX28);
    let kg2 = qty_ty(2, "-100.00", "100.00", "kg");
    let g2 = qty_ty(2, "-100.00", "100.00", "g");
    let l0 = list_ty(&d0, 2);
    let l1 = list_ty(&d1, 2);
    let l2 = list_ty(&d2, 2);
    let l28 = list_ty(&d28, 2);
    let l_kg2 = list_ty(&kg2, 2);
    let l_i64 = list_ty(&i64_ty, 2);
    let opt_d0 = opt_ty(&d0);

    let ok_cases = [
        ([&d0, &d0, &l0], "5", "2", json!(["2", "3"])),
        ([&d0, &d0, &l0], "-5", "-2", json!(["2", "3"])),
        ([&d0, &d0, &l0], "-5", "2", json!(["-3", "-2"])),
        ([&d0, &d0, &l0], "5", "-2", json!(["-3", "-2"])),
        ([&d0, &d0, &l0], "-1", "2", json!(["-1", "0"])),
        ([&d0, &d0, &l0], "1", "-2", json!(["-1", "0"])),
        ([&d2, &d2, &l2], "0.05", "2.00", json!(["0.02", "0.03"])),
        ([&d2, &d2, &l2], "-0.05", "2.00", json!(["-0.03", "-0.02"])),
        ([&d2, &d2, &l2], "0.05", "-2.00", json!(["-0.03", "-0.02"])),
        ([&d2, &d2, &l2], "1.00", "3.00", json!(["0.33"])),
        ([&d2, &d2, &l2], "2.00", "3.00", json!(["0.67"])),
        ([&d2, &d2, &l2], "-1.00", "3.00", json!(["-0.33"])),
        ([&d2, &d2, &l2], "-2.00", "3.00", json!(["-0.67"])),
        ([&d2, &d2, &l2], "1.00", "0.00", json!([])),
        ([&d2, &d2, &l2], "0.00", "0.00", json!([])),
        ([&d2, &d2, &l2], "0.00", "-2.00", json!(["0.00"])),
        ([&kg2, &kg2, &l2], "0.05", "2.00", json!(["0.02", "0.03"])),
        ([&d2, &d2, &l2], NEAR_MAX2_OK, "0.99", json!([MAX2])),
        ([&d2, &d2, &l2], NEAR_MAX2_OVER, "0.99", json!([])),
        ([&d1, &d1, &l1], NEAR_MAX1_OVER, "0.7", json!([])),
        ([&d1, &d1, &l1], NEAR_MAX1_OK, "0.7", json!([MAX1_M1])),
        ([&d28, &d28, &l28], MAX28, MAX28, json!([ONE28])),
        ([&d28, &d28, &l28], MAX28, MAX28_M1, json!([ONE28])),
        (
            [&d28, &d28, &l28],
            MAX28,
            TWO28,
            json!([HALF_MAX28_LO, HALF_MAX28_HI]),
        ),
        (
            [&d28, &d28, &l28],
            MIN28,
            TWO28,
            json!([NEG_HALF_MAX28_LO, NEG_HALF_MAX28_HI]),
        ),
        (
            [&d28, &d28, &l28],
            MAX28,
            NEG_TWO28,
            json!([NEG_HALF_MAX28_LO, NEG_HALF_MAX28_HI]),
        ),
        ([&d28, &d28, &l28], MAX28, ONE28, json!([MAX28])),
        ([&d28, &d28, &l28], MAX28, HALF28, json!([])),
        ([&d28, &d28, &l28], MAX28, ULP28, json!([])),
        ([&d28, &d28, &l28], MAX28, ZERO28, json!([])),
    ];
    let nq = "nearest-quotients";
    finite::check_property(ok_cases, |(tys, a, b, want)| {
        let req = bin_req(nq, tys, json!(a), json!(b));
        assert_eq!(eval_ok(&req), want);
    });

    let mut fuel_req = bin_req(nq, [&d28, &d28, &l28], json!(MAX28), json!(MAX28));
    fuel_req["fuel"] = json!(31);
    let out = execute("eval-program", &fuel_req).unwrap();
    assert_eq!(out["fuelUsed"], 31);
    fuel_req["fuel"] = json!(30);
    assert_eq!(eval_err(&fuel_req), "out-of-fuel");

    let l0_one = list_ty(&d0, 1);
    let max1 = bin_req(nq, [&d0, &d0, &l0_one], json!("5"), json!("2"));
    assert_eq!(eval_err(&max1), "list-too-long");
    let opt_l0 = opt_ty(&l0);
    let opt_list = bin_req(nq, [&d0, &d0, &opt_l0], json!("5"), json!("2"));
    assert_eq!(eval_ok(&opt_list), json!(["2", "3"]));

    let bad_shapes = [
        ([&d2, &d0, &l2], json!("1.00"), json!("1")),
        ([&d2, &d28, &l2], json!("1.00"), json!(ONE28)),
        ([&kg2, &g2, &l2], json!("1.00"), json!("1.00")),
        ([&kg2, &d2, &l2], json!("1.00"), json!("1.00")),
        ([&kg2, &kg2, &l_kg2], json!("1.00"), json!("1.00")),
        ([&i64_ty, &i64_ty, &l0], json!(5), json!(2)),
        ([&d0, &i64_ty, &l0], json!("5"), json!(2)),
        ([&d0, &d0, &d0], json!("5"), json!("2")),
        ([&d0, &d0, &opt_d0], json!("5"), json!("2")),
        ([&d0, &d0, &l_i64], json!("5"), json!("2")),
    ];
    finite::check_property(bad_shapes, |(tys, a, b)| {
        let req = bin_req("nearest-quotients", tys, a, b);
        assert_eq!(eval_err(&req), "type");
    });

    let dormant_cross_scale = json!({
        "program": {
            "params": [{"name": "a", "ty": &d2}, {"name": "b", "ty": &d0}],
            "body": {
                "lets": [
                    {"id": 0, "ty": &d2, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": &d0, "op": {"kind": "param", "param": 1}},
                    {
                        "id": 2,
                        "ty": {"kind": "bool"},
                        "op": {"kind": "const", "value": {"kind": "bool", "value": false}}
                    },
                    {
                        "id": 3,
                        "ty": &l2,
                        "op": {
                            "kind": "if",
                            "cond": 2,
                            "then": {
                                "lets": [{
                                    "id": 4,
                                    "ty": &l2,
                                    "op": {
                                        "kind": "bin",
                                        "fun": "nearest-quotients",
                                        "lhs": 0,
                                        "rhs": 1
                                    }
                                }],
                                "result": 4
                            },
                            "otherwise": {
                                "lets": [{"id": 5, "ty": &l2, "op": {"kind": "list", "items": []}}],
                                "result": 5
                            }
                        }
                    }
                ],
                "result": 3
            }
        },
        "input": {"a": "1.00", "b": "1"}
    });
    assert_eq!(eval_err(&dormant_cross_scale), "type");
}
