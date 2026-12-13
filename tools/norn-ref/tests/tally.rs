mod support;

use norn_ref::execute;
use serde_json::{Value, json};
use support::{bind, constant, dec, int, program};

const MAX96: &str = "79228162514264337593543950335";
const MAX2: &str = "792281625142643375935439503.35";
const NEG_MAX2: &str = "-792281625142643375935439503.35";
const CMPS: [&str; 6] = [
    "equal",
    "not-equal",
    "less",
    "less-or-equal",
    "greater",
    "greater-or-equal",
];

fn wide(scale: usize) -> Value {
    let (whole, frac) = MAX96.split_at(MAX96.len() - scale);
    let hi = if scale == 0 {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    json!({"kind":"decimal","scale":scale,"lo":format!("-{hi}"),"hi":hi})
}

fn list(elem: &Value, max_len: usize) -> Value {
    json!({"kind":"list","elem":elem,"maxLen":max_len})
}

fn qty(scale: u8, code: &str) -> Value {
    json!({"kind":"quantity","amount":{"scale":scale,"lo":"-1000000","hi":"1000000"},
        "unit":{"system":"ucum","code":code}})
}

fn row_kind() -> Value {
    json!({"kind":"enum","values":["open","held"]})
}

fn row() -> Value {
    json!({"kind":"record","members":{
        "a":dec(2),
        "k":row_kind(),
        "o":{"kind":"option","inner":dec(2)},
        "t":{"kind":"text","maxBytes":128}
    }})
}

fn rows(cells: &[(&str, &str)]) -> Value {
    cells
        .iter()
        .map(|(a, k)| json!({"a":a,"k":k,"o":null,"t":k}))
        .collect()
}

fn sum(field: Option<&str>, cmp: &str) -> Value {
    let mut m = json!({"kind":"sum-compare","cmp":cmp,"rhs":1});
    if let Some(field) = field {
        m["field"] = json!(field);
    }
    m
}

fn tally(measure: Value, filter: Option<(&str, &str)>) -> Value {
    let mut op = json!({"kind":"tally","list":0,"measure":measure});
    if let Some((field, cmp)) = filter {
        op["filter"] = json!({"field":field,"cmp":cmp,"rhs":2});
    }
    op
}

struct Fixture {
    xs: (Value, Value),
    r: (Value, Value),
    f: (Value, Value),
    fuel: u64,
}

type Outcome = Result<(Value, u64), String>;

impl Fixture {
    fn new(ty: Value, items: Value) -> Self {
        Self {
            xs: (ty, items),
            r: (dec(2), json!("0")),
            f: (dec(2), json!("0")),
            fuel: 1_000_000,
        }
    }

    fn r(mut self, ty: Value, value: &str) -> Self {
        self.r = (ty, json!(value));
        self
    }

    fn f(mut self, ty: Value, value: &str) -> Self {
        self.f = (ty, json!(value));
        self
    }

    fn body(&self, lets: Vec<Value>) -> Value {
        let mut all: Vec<Value> = (0..3_u32)
            .zip([&self.xs.0, &self.r.0, &self.f.0])
            .map(|(id, ty)| bind(id, ty, json!({"kind":"param","param":id})))
            .collect();
        all.extend(lets);
        let mut p = program(&all, 3);
        p["params"] = json!([
            {"name":"xs","ty":self.xs.0},
            {"name":"r","ty":self.r.0},
            {"name":"f","ty":self.f.0}
        ]);
        p
    }

    fn eval(&self, program: &Value) -> Outcome {
        let input = json!({"xs":self.xs.1,"r":self.r.1,"f":self.f.1});
        execute(
            "eval-program",
            &json!({"program":program,"input":input,"fuel":self.fuel}),
        )
        .map(|out| (out["value"].clone(), out["fuelUsed"].as_u64().unwrap_or(0)))
        .map_err(|fault| fault.code().to_owned())
    }

    fn run(&self, op: Value, out: &Value) -> Outcome {
        self.eval(&self.body(vec![bind(3, out, op)]))
    }

    fn sum(&self, field: Option<&str>, cmp: &str, filter: Option<(&str, &str)>) -> Value {
        self.run(tally(sum(field, cmp), filter), &json!({"kind":"bool"}))
            .map(|(v, _)| v)
            .unwrap_or_else(|code| json!(code))
    }

    fn count(&self, filter: Option<(&str, &str)>) -> Value {
        self.run(tally(json!({"kind":"count"}), filter), &int())
            .map(|(v, _)| v)
            .unwrap_or_else(|code| json!(code))
    }
}

fn holds(cmps: &[bool; 6]) -> Vec<(&'static str, Value)> {
    CMPS.iter().zip(cmps).map(|(c, h)| (*c, json!(h))).collect()
}

#[test]
fn sums_are_exact_in_every_order_and_beyond_storage() {
    let terms = [MAX2, "0.01", NEG_MAX2];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let rhs_table = [
        ("0.01", 2, [true, false, false, true, false, true]),
        ("0.010", 3, [true, false, false, true, false, true]),
        ("0.05", 2, [false, true, true, true, false, false]),
        ("0.009", 3, [false, true, false, false, true, true]),
    ];
    for perm in perms {
        let items: Value = perm.iter().map(|i| json!(terms[*i])).collect();
        for (rhs, scale, expect) in rhs_table {
            let fx = Fixture::new(list(&wide(2), 3), items.clone()).r(wide(scale), rhs);
            for (cmp, want) in holds(&expect) {
                assert_eq!(fx.sum(None, cmp, None), want, "{perm:?} {cmp} {rhs}");
            }
        }
    }

    let big = |pos: usize, neg: usize, tail: &str, rhs: &str| {
        let mut items = vec![json!(MAX2); pos];
        items.extend(vec![json!(NEG_MAX2); neg]);
        items.push(json!(tail));
        Fixture::new(list(&wide(2), 10_000), Value::Array(items)).r(wide(2), rhs)
    };
    let cases = [
        (big(9_999, 0, MAX2, MAX2), "greater", true),
        (big(9_999, 0, MAX2, MAX2), "equal", false),
        (big(1, 0, MAX2, MAX2), "greater", true),
        (big(4_999, 4_999, "0.01", "0.01"), "equal", true),
        (big(4_999, 4_999, "0.01", "0.00"), "greater", true),
        (big(5_000, 4_999, NEG_MAX2, "0"), "equal", true),
    ];
    for (fx, cmp, want) in cases {
        assert_eq!(fx.sum(None, cmp, None), json!(want), "{cmp}");
    }
}

#[test]
fn integer_sums_cancel_past_i64_and_empty_lists_are_zero() {
    let ints = |items: &[i64]| {
        let items: Value = items.iter().map(|n| json!(n.to_string())).collect();
        Fixture::new(list(&int(), 8), items)
    };
    let cases = [
        (
            ints(&[i64::MAX, i64::MAX, i64::MIN, i64::MIN, 2]),
            "0",
            "equal",
        ),
        (ints(&[i64::MAX, 1]), "9223372036854775807", "greater"),
        (ints(&[i64::MIN, -1, i64::MAX]), "-1", "less"),
        (ints(&[]), "0", "equal"),
    ];
    for (fx, rhs, cmp) in cases {
        let fx = fx.r(int(), rhs);
        assert_eq!(fx.sum(None, cmp, None), json!(true), "{cmp} {rhs}");
    }
    let empty = Fixture::new(list(&row(), 4), json!([]));
    assert_eq!(
        empty.r(wide(3), "0.000").sum(Some("a"), "equal", None),
        json!(true)
    );
    let empty = Fixture::new(list(&row(), 4), json!([]));
    assert_eq!(empty.count(Some(("a", "less"))), json!(0));
}

#[test]
fn filters_admit_rows_by_one_field_against_an_outer_scalar() {
    let book = rows(&[("1.00", "open"), ("2.50", "held"), ("4.00", "open")]);
    let fx = Fixture::new(list(&row(), 3), book).f(wide(3), "2.500");
    for (cmp, want) in CMPS.iter().zip([1, 2, 1, 2, 1, 2]) {
        assert_eq!(fx.count(Some(("a", *cmp))), json!(want), "{cmp}");
    }
    assert_eq!(fx.count(None), json!(3));

    let open = |fx: Fixture| fx.f(row_kind(), "open");
    let book = rows(&[("1.00", "open"), ("2.50", "held"), ("4.00", "open")]);
    let fx = open(Fixture::new(list(&row(), 3), book.clone()));
    assert_eq!(fx.count(Some(("k", "equal"))), json!(2));
    assert_eq!(fx.count(Some(("k", "not-equal"))), json!(1));
    let fx = open(Fixture::new(list(&row(), 3), book).r(dec(2), "5.00"));
    for (cmp, want) in holds(&[true, false, false, true, false, true]) {
        assert_eq!(fx.sum(Some("a"), cmp, Some(("k", "equal"))), want, "{cmp}");
    }
    assert_eq!(
        fx.sum(Some("a"), "equal", Some(("k", "not-equal"))),
        json!(false)
    );
}

#[test]
fn types_units_and_wire_shapes_are_checked() {
    let book = || rows(&[("1.00", "open")]);
    let kg = || Fixture::new(list(&qty(2, "kg"), 2), json!(["1.25", "0.75"]));
    assert_eq!(
        kg().r(qty(3, "kg"), "2.000").sum(None, "equal", None),
        json!(true)
    );
    let by_row = || Fixture::new(list(&row(), 1), book());
    let text = |n: usize| json!({"kind":"text","maxBytes":n});
    let refused = [
        (
            "quantity vs decimal",
            kg().r(dec(2), "2.00").sum(None, "equal", None),
        ),
        (
            "kg vs g",
            kg().r(qty(2, "g"), "2.00").sum(None, "equal", None),
        ),
        ("option term", by_row().sum(Some("o"), "equal", None)),
        (
            "text term",
            by_row().r(text(8), "x").sum(Some("t"), "equal", None),
        ),
        ("record term", by_row().sum(None, "equal", None)),
        ("missing field", by_row().sum(Some("z"), "equal", None)),
        ("scalar filter", kg().count(Some(("a", "equal")))),
        (
            "ordered enum",
            by_row().f(row_kind(), "open").count(Some(("k", "less"))),
        ),
        ("text vs decimal", by_row().count(Some(("t", "equal")))),
        (
            "ordered text",
            by_row().f(text(8), "x").count(Some(("t", "less"))),
        ),
        ("option filter", by_row().count(Some(("o", "equal")))),
    ];
    for (case, got) in refused {
        assert_eq!(got, json!("type"), "{case}");
    }
    let fx = by_row();
    let wrong_out = [
        (tally(json!({"kind":"count"}), None), json!({"kind":"bool"})),
        (tally(sum(Some("a"), "equal"), None), int()),
        (
            tally(json!({"kind":"count"}), None),
            json!({"kind":"option","inner":int()}),
        ),
    ];
    for (op, out) in wrong_out {
        assert_eq!(fx.run(op, &out), Err("type".to_owned()));
    }
    let not_list = Fixture::new(int(), json!("3"));
    assert_eq!(not_list.count(None), json!("type"));
    let narrow = json!({"kind":"int","lo":0,"hi":0});
    assert_eq!(
        fx.run(tally(json!({"kind":"count"}), None), &narrow),
        Err("out-of-range".to_owned())
    );
    for bad in [
        json!({"kind":"tally","list":0,"measure":{"kind":"sum-compare","cmp":"Equal","rhs":1}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"sum-compare","cmp":"eq","rhs":1}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"sum"}}),
        json!({"kind":"tally","list":0,"filter":{"field":"a","cmp":"equal","rhs":2,"x":0},
            "measure":{"kind":"count"}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"count"},"extra":0}),
        json!({"kind":"tally","list":0,"measure":{"kind":"count","rhs":1}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"count","cmp":"equal"}}),
        json!({"kind":"tally","list":0,"measure":"count"}),
        json!({"kind":"tally","list":"0","measure":{"kind":"count"}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"sum-compare","cmp":"equal","rhs":"1"}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"sum-compare","cmp":1,"rhs":1}}),
        json!({"kind":"tally","list":0,"measure":{"kind":"sum-compare","field":1,"cmp":"equal","rhs":1}}),
        json!({"kind":"tally","list":0,"filter":{"field":"a","cmp":"equal","rhs":"2"},
            "measure":{"kind":"count"}}),
        json!({"kind":"tally","list":0,"filter":{"field":7,"cmp":"equal","rhs":2},
            "measure":{"kind":"count"}}),
    ] {
        assert_eq!(fx.run(bad, &int()), Err("invalid-ir".to_owned()));
    }
}

#[test]
fn outer_numeric_operands_fit_96_bit_scale_before_comparing() {
    let past = "79228162514264337593543950336";
    let huge = json!({"kind":"decimal","scale":0,"lo":format!("-{past}"),"hi":past});
    let fine = json!({"kind":"decimal","scale":29,"lo":"-1","hi":"1"});
    let tiny = format!("0.{}", "0".repeat(29));
    let ints = || Fixture::new(list(&int(), 4), json!([]));
    let by_row = || Fixture::new(list(&row(), 4), json!([]));
    let cases = [
        (
            "sum rhs at 2^96-1",
            ints().r(wide(0), MAX96).sum(None, "less", None),
            json!(true),
        ),
        (
            "sum rhs past 2^96",
            ints().r(huge.clone(), past).sum(None, "less", None),
            json!("overflow"),
        ),
        (
            "sum rhs scale 29",
            ints().r(fine.clone(), &tiny).sum(None, "equal", None),
            json!("overflow"),
        ),
        (
            "filter rhs past 2^96",
            by_row().f(huge, past).count(Some(("a", "equal"))),
            json!("overflow"),
        ),
        (
            "filter rhs scale 29",
            by_row().f(fine, &tiny).count(Some(("a", "less"))),
            json!("overflow"),
        ),
        (
            "filter rhs at 2^96-1",
            by_row().f(wide(0), MAX96).count(Some(("a", "less"))),
            json!(0),
        ),
    ];
    for (case, got, want) in cases {
        assert_eq!(got, want, "{case}");
    }
}

#[test]
fn dormant_branches_are_type_checked() {
    let fx = Fixture::new(list(&row(), 1), rows(&[("1.00", "open")]));
    let branch = |op: Value| {
        let then = json!({"lets":[bind(10, &int(), op)],"result":10});
        let otherwise = json!({"lets":[constant(11, &int(), "int", json!(7))],"result":11});
        let pick = json!({"kind":"if","cond":4,"then":then,"otherwise":otherwise});
        let cond = constant(4, &json!({"kind":"bool"}), "bool", json!(false));
        fx.eval(&fx.body(vec![cond, bind(3, &int(), pick)]))
            .map(|(v, _)| v)
    };
    let count = json!({"kind":"count"});
    let bad = tally(count.clone(), Some(("k", "greater")));
    assert_eq!(branch(bad), Err("type".to_owned()));
    assert_eq!(branch(tally(count, Some(("a", "greater")))), Ok(json!(7)));
}

#[test]
fn fuel_is_precharged_from_max_len_and_operand_weights() {
    let count = || json!({"kind":"count"});
    let text = |n: usize| json!({"kind":"text","maxBytes":n});
    let one = rows(&[("1.00", "open")]);
    let bindings = 4;
    let cases = [
        (tally(count(), None), 8, &one, dec(2), json!(1), 8),
        (tally(count(), None), 8, &json!([]), dec(2), json!(0), 8),
        (
            tally(count(), Some(("a", "less"))),
            8,
            &one,
            dec(2),
            json!(0),
            8 * (1 + 1 + 1),
        ),
        (
            tally(sum(Some("a"), "equal"), Some(("a", "less"))),
            8,
            &one,
            dec(2),
            json!(true),
            8 * (1 + 2 + 1),
        ),
        (
            tally(count(), Some(("t", "equal"))),
            5,
            &one,
            text(64),
            json!(0),
            5 * (1 + 3 + 2),
        ),
        (
            tally(count(), Some(("t", "equal"))),
            20_000,
            &one,
            text(1 << 24),
            json!(0),
            10_000 * (1 + 3 + (1 + (1 << 20) / 64)),
        ),
    ];
    for (op, max_len, items, frhs, want, cost) in cases {
        let mut fx = Fixture::new(list(&row(), max_len), items.clone());
        fx.f = (frhs, json!("0"));
        let out = if want.is_boolean() {
            json!({"kind":"bool"})
        } else {
            int()
        };
        let used = bindings + cost;
        let program = fx.body(vec![bind(3, &out, op)]);
        fx.fuel = used;
        assert_eq!(fx.eval(&program), Ok((want, used)), "{program}");
        fx.fuel = used - 1;
        assert_eq!(
            fx.eval(&program),
            Err("out-of-fuel".to_owned()),
            "{program}"
        );
    }
}
