mod support;

use norn_ref::execute;
use serde_json::{Value, json};
use support::{bind, constant, dec, int, program};

type Want<'a> = Result<Value, &'a str>;

const NY: &str = "America/New_York";
const BYTE_BOUND: [(usize, usize, Result<usize, &str>); 3] = [
    (349_521, 0, Ok(4)),
    (349_521, 1, Err("list-too-long")),
    (350_000, 350_001, Err("text-too-long")),
];

fn run(req: &Value) -> Result<Value, String> {
    execute("eval-program", req).map_err(|e| e.code().to_owned())
}

fn eval(req: &Value) -> Value {
    run(req).expect("reference value")["value"].clone()
}

fn trap(req: &Value) -> String {
    run(req).expect_err("reference trap")
}

fn check(req: &Value, want: Want<'_>) {
    assert_eq!(
        run(req).map(|r| r["value"].clone()),
        want.map_err(str::to_owned)
    );
}

fn check_len(req: &Value, want: Result<usize, &str>) {
    let got = run(req).map(|r| r["value"].as_array().expect("list value").len());
    assert_eq!(got, want.map_err(str::to_owned));
}

fn check_used(req: &Value, used: u64, want: Want<'_>) {
    let want = want.map(|value| json!({"value":value,"fuelUsed":used}));
    assert_eq!(run(req), want.map_err(str::to_owned));
}

fn check_fuel(req: &Value, fuel: u64, want: Want<'_>) {
    let mut req = if req.get("program").is_some() {
        req.clone()
    } else {
        json!({"program":req})
    };
    req["fuel"] = json!(fuel);
    let ok = want.is_ok();
    check_used(&req, fuel, want);
    if ok {
        req["fuel"] = json!(fuel - 1);
        assert_eq!(trap(&req), "out-of-fuel");
    }
}

fn gate<T>(accepted: bool, value: T, code: &str) -> Result<T, &str> {
    if accepted { Ok(value) } else { Err(code) }
}

fn boolean() -> Value {
    json!({"kind":"bool"})
}

fn text(max: usize) -> Value {
    json!({"kind":"text","maxBytes":max})
}

fn list_of(max: usize, elem: &Value) -> Value {
    json!({"kind":"list","maxLen":max,"elem":elem})
}

fn opt(inner: &Value) -> Value {
    json!({"kind":"option","inner":inner})
}

fn enum_of(values: &[&str]) -> Value {
    json!({"kind":"enum","values":values})
}

fn quantity(scale: u8, system: &str, code: &str) -> Value {
    json!({
        "kind":"quantity",
        "amount":{"scale":scale,"lo":"-1000","hi":"1000"},
        "unit":{"system":system,"code":code}
    })
}

fn malformed_quantities() -> Vec<Value> {
    let amount = json!({"scale":2,"lo":"-1000","hi":"1000"});
    let units = [
        json!("kg"),
        Value::Null,
        json!(1),
        json!(true),
        json!([]),
        json!({}),
        json!({"system":"ucum"}),
        json!({"code":"kg"}),
        json!({"system":"si","code":"kg"}),
        json!({"system":"UCUM","code":"kg"}),
        json!({"system":"QUDT","code":"unit:KiloGM"}),
        json!({"system":"Ucum","code":"kg"}),
        json!({"system":1,"code":"kg"}),
        json!({"system":null,"code":"kg"}),
        json!({"system":"ucum","code":1}),
        json!({"system":"ucum","code":null}),
        json!({"system":"ucum","code":["kg"]}),
        json!({"system":"ucum","code":"kg","extra":true}),
        json!({"system":"qudt","code":"unit:KiloGM","uri":"https://example.invalid"}),
    ];
    let mut out = vec![json!({"kind":"quantity","amount":amount})];
    out.extend(units.map(|unit| json!({"kind":"quantity","amount":amount,"unit":unit})));
    out
}

fn sized_record() -> Value {
    json!({"kind":"record","members":{"d":dec(2),"n":int(),"pad":text(600_000)}})
}

fn record_pairs() -> [(Value, Value, Result<usize, &'static str>); 3] {
    let (max, min) = (i64::MAX.to_string(), i64::MIN.to_string());
    let row = |d: &str, n: &str, pad| json!({"d":d,"n":n,"pad":"x".repeat(pad)});
    let first = row("1.00", &max, 524_247);
    [
        (first.clone(), row("1.00", &max, 524_246), Ok(2)),
        (
            first.clone(),
            row("10.00", &max, 524_246),
            Err("list-too-long"),
        ),
        (first, row("1.00", &min, 524_246), Err("list-too-long")),
    ]
}

fn param(id: u32, ty: &Value, index: u32) -> Value {
    bind(id, ty, json!({"kind":"param","param":index}))
}

fn param_program(params: &[(&str, &Value)], lets: &[Value], result: u32) -> Value {
    let mut all: Vec<Value> = (0..)
        .zip(params)
        .map(|(i, (_, ty))| param(i, ty, i))
        .collect();
    all.extend_from_slice(lets);
    let mut p = program(&all, result);
    p["params"] = params
        .iter()
        .map(|(name, ty)| json!({"name":name,"ty":ty}))
        .collect();
    p
}

fn block(lets: &[Value], result: u32) -> Value {
    json!({"lets":lets,"result":result})
}

fn if_op(cond: u32, then: Value, otherwise: Value) -> Value {
    json!({"kind":"if","cond":cond,"then":then,"otherwise":otherwise})
}

fn match_op(scrutinee: u32) -> Value {
    json!({"kind":"match","table":0,"scrutinees":[scrutinee]})
}

fn fold_op(list: u32, init: u32, acc: u32, elem: u32, step: Value) -> Value {
    json!({"kind":"fold","list":list,"init":init,"acc":acc,"elem":elem,"step":step})
}

fn arm(pat: Value, body: Value) -> Value {
    json!({"pats":[pat],"body":body})
}

fn wild() -> Value {
    json!({"kind":"wild"})
}

fn is_true() -> Value {
    json!({"kind":"bool","value":true})
}

fn table(policy: &str, arms: &[Value]) -> Value {
    json!({"hitPolicy":policy,"columns":[boolean()],"arms":arms})
}

fn untaken(prelude: &[Value], id: u32, ty: &Value, then: &[Value], then_result: u32) -> Value {
    let mut lets = vec![constant(0, &boolean(), "bool", json!(false))];
    lets.extend_from_slice(prelude);
    lets.push(bind(
        id,
        ty,
        if_op(0, block(then, then_result), block(&[], 1)),
    ));
    program(&lets, id)
}

fn unmatched(prelude: &[Value], id: u32, ty: &Value, lets: &[Value], result: u32) -> Value {
    let mut all = vec![constant(0, &boolean(), "bool", json!(true))];
    all.extend_from_slice(prelude);
    all.push(bind(id, ty, match_op(0)));
    let mut p = program(&all, id);
    let arms = [
        arm(is_true(), block(&[], 1)),
        arm(wild(), block(lets, result)),
    ];
    p["tables"] = json!([table("first", &arms)]);
    p
}

fn concat(lhs: u32, rhs: u32) -> Value {
    json!({"kind":"list-concat","lhs":lhs,"rhs":rhs})
}

fn concat_prog(left: &Value, right: &Value, out: &Value) -> Value {
    param_program(
        &[("a", left), ("b", right)],
        &[bind(2, out, concat(0, 1))],
        2,
    )
}

fn ab(prog: &Value, a: Value, b: Value) -> Value {
    json!({"program":prog,"input":{"a":a,"b":b}})
}

fn scaled(fun: &str, lhs: u32, rhs: u32, scale: u8, rounding: &str) -> Value {
    json!({"kind":"scaled-binary","fun":fun,"lhs":lhs,"rhs":rhs,"scale":scale,"rounding":rounding})
}

fn binary(lhs: Value, rhs: Value, out: &Value, op: Value) -> Value {
    program(&[lhs, rhs, bind(2, out, op)], 2)
}

fn resolve_op(local: u32, zone: u32, policy: u32) -> Value {
    json!({"kind":"resolve-local-timestamp","local":local,"zone":zone,"policy":policy})
}

#[test]
fn exact_integer_wire_has_one_encoding_per_value() {
    for (raw, accepted) in [
        (json!(9007199254740991_i64), true),
        (json!("-9007199254740992"), true),
        (json!(i64::MIN.to_string()), true),
        (json!(i64::MAX.to_string()), true),
        (json!("1"), false),
        (json!(9007199254740992_i64), false),
        (json!("-09007199254740992"), false),
        (json!("9223372036854775808"), false),
    ] {
        let want = gate(accepted, raw.clone(), "invalid-ir");
        check(&program(&[constant(0, &int(), "int", raw)], 0), want);
    }
}

#[test]
fn collection_constructors_and_inputs_obey_the_same_item_limits() {
    let row = json!({"kind":"record","members":{"qty":int()}});
    for (max, count, accepted) in [
        (0, 0, true),
        (1, 2, false),
        (20_000, 10_000, true),
        (20_000, 10_001, false),
    ] {
        let list = list_of(max, &row);
        let rows = json!(vec![json!({"qty":7}); count]);
        let want = gate(accepted, rows.clone(), "list-too-long");
        let constructed = program(
            &[
                constant(0, &int(), "int", json!(7)),
                bind(1, &row, json!({"kind":"record","fields":{"qty":0}})),
                bind(2, &list, json!({"kind":"list","items":vec![1; count]})),
            ],
            2,
        );
        check(&constructed, want.clone());
        let read = param_program(&[("rows", &list)], &[], 0);
        check(&json!({"program":read,"input":{"rows":rows}}), want);
    }

    // Aggregate 1 MiB canonical byte bound and later-element trap precedence
    // across Op::List, Ty::read (param), and Policy::Collect (Ty::conform).
    let wide = text(400_000);
    let elem = text(350_000);
    let pair = [("a", &wide), ("b", &wide)];
    let bounded = list_of(4, &elem);
    let list_at = |ty: &Value, items: Value| bind(2, ty, json!({"kind":"list","items":items}));
    let mut constructed = param_program(&pair, &[list_at(&bounded, json!([0, 0, 0, 1]))], 2);
    let mut collected = param_program(
        &pair,
        &[
            constant(2, &boolean(), "bool", json!(true)),
            bind(3, &bounded, match_op(2)),
        ],
        3,
    );
    let pick = |id| arm(wild(), block(&[], id));
    collected["tables"] = json!([table("collect", &[pick(0), pick(0), pick(0), pick(1)])]);
    let read_list = param_program(&[("items", &bounded)], &[], 0);
    for (len, tail, want) in BYTE_BOUND {
        let (a, b) = ("x".repeat(len), "y".repeat(tail));
        check_len(&json!({"program":constructed,"input":{"a":a,"b":b}}), want);
        check_len(&json!({"program":collected,"input":{"a":a,"b":b}}), want);
        check_len(
            &json!({"program":read_list,"input":{"items":[a,a,a,b]}}),
            want,
        );
    }

    // Item-count overflow traps list-too-long before inspecting elements; repeated overflowing
    // operands skip redundant copies while still trapping a later bad item.
    constructed["body"]["lets"][2]["ty"] = list_of(3, &elem);
    let mut many = vec![0; 9_999];
    many.push(1);
    let repeated = param_program(&pair, &[list_at(&list_of(10_000, &elem), json!(many))], 2);
    for (prog, tail, code) in [
        (&constructed, 350_001, "list-too-long"),
        (&repeated, 0, "list-too-long"),
        (&repeated, 350_001, "text-too-long"),
    ] {
        let input = json!({"a":"x".repeat(350_000),"b":"y".repeat(tail)});
        check(&json!({"program":prog,"input":input}), Err(code));
    }

    // Control-character escaping (2-byte and 6-byte) and precomposed NFC UTF-8 at exact 1 MiB.
    let full_text = text(1_048_576);
    let one = list_of(1, &full_text);
    let one_construct = param_program(
        &[("s", &full_text)],
        &[bind(1, &one, json!({"kind":"list","items":[0]}))],
        1,
    );
    let one_read = param_program(&[("items", &one)], &[], 0);
    let mixed = "\"\\\u{08}\u{0c}\n\r\t\u{7f}\u{00}";
    for (prefix, unit, count) in [
        ("", "\u{001f}", 174_762),
        ("", "\n", 524_286),
        (mixed, "x", 1_048_551),
        ("", "é", 524_286),
    ] {
        let fit = format!("{prefix}{}", unit.repeat(count));
        for (sample, accepted) in [(format!("{fit}a"), false), (fit, true)] {
            let want = gate(accepted, json!([sample]), "list-too-long");
            check(
                &json!({"program":one_construct,"input":{"s":sample}}),
                want.clone(),
            );
            check(
                &json!({"program":one_read,"input":{"items":[sample]}}),
                want,
            );
        }
    }

    // Control-character expansion past 1 MiB still yields to a later element trap.
    let ctrl_wide = text(200_000);
    let ctrl = param_program(
        &[("a", &ctrl_wide), ("b", &ctrl_wide)],
        &[list_at(&list_of(2, &text(175_000)), json!([0, 1]))],
        2,
    );
    let input = json!({"a":"\u{001f}".repeat(174_763),"b":"z".repeat(175_001)});
    check(&json!({"program":ctrl,"input":input}), Err("text-too-long"));

    // Canonical record sizing uses normalized decimals ("1.00" -> 1 byte) and unquoted integers.
    let rec_read = param_program(&[("rows", &list_of(2, &sized_record()))], &[], 0);
    for (row0, row1, want) in record_pairs() {
        check_len(
            &json!({"program":rec_read,"input":{"rows":[row0,row1]}}),
            want,
        );
    }
}

#[test]
fn text_limits_count_utf8_bytes_even_when_declared_wider() {
    for (max, repeats, accepted) in [
        (1, 1, false),
        (2, 1, true),
        (2_000_000, 524_288, true),
        (2_000_000, 524_289, false),
    ] {
        let value = json!("é".repeat(repeats));
        let p = program(&[constant(0, &text(max), "text", value.clone())], 0);
        check(&p, gate(accepted, value, "text-too-long"));
    }
}

#[test]
fn scoped_fold_unwrap_field_and_fuel() {
    let optional = opt(&int());
    let record = json!({"kind":"record","members":{"qty":optional}});
    let list = list_of(4, &record);
    let step = block(
        &[
            bind(
                4,
                &optional,
                json!({"kind":"field","record":3,"field":"qty"}),
            ),
            bind(5, &int(), json!({"kind":"unwrap","value":4})),
            bind(6, &int(), json!({"kind":"bin","fun":"add","lhs":2,"rhs":5})),
        ],
        6,
    );
    let p = param_program(
        &[("lines", &list)],
        &[
            constant(1, &int(), "int", json!(0)),
            bind(7, &int(), fold_op(0, 1, 2, 3, step)),
        ],
        7,
    );
    let mut req = json!({"program":p,"input":{"lines":[{"qty":2},{"qty":7}]}});
    check_fuel(&req, 11, Ok(json!(9)));
    req["fuel"] = json!(10);
    req["input"]["lines"][0]["qty"] = Value::Null;
    assert_eq!(trap(&req), "unwrap-none");
}

#[test]
fn effective_dates_are_half_open_and_missing_is_optional_only_when_declared() {
    let settings = json!([
        {"key":"rate","type":int(),"value":"1","effectiveFrom":"2024-01-01",
         "effectiveTo":"2024-02-01"},
        {"key":"rate","type":int(),"value":"2","effectiveFrom":"2024-02-01T00:00:00Z"}
    ]);
    let p = program(
        &[bind(0, &int(), json!({"kind":"read-setting","key":"rate"}))],
        0,
    );
    let mut req = json!({"settings":settings,"program":p,"today":"2024-02-01"});
    assert_eq!(eval(&req), 2);
    req["today"] = json!("2023-12-31");
    assert_eq!(trap(&req), "setting-missing");
    req["program"]["body"]["lets"][0]["ty"] = opt(&int());
    assert_eq!(eval(&req), Value::Null);
    req["settings"][0]["effectiveTo"] = json!("2024-02-02");
    assert_eq!(trap(&req), "setting-overlap");
}

#[test]
fn only_the_selected_branch_runs_and_calendar_clamp_respects_leap_years() {
    let date = json!({"kind":"date"});
    let target = |mode: &str| {
        let op = json!({"kind":"date-add-months","date":0,"months":1,"mode":mode});
        block(&[bind(3, &date, op)], 3)
    };
    let p = program(
        &[
            constant(0, &date, "date", json!("2024-01-31")),
            constant(1, &int(), "int", json!(1)),
            bind(
                2,
                &boolean(),
                json!({"kind":"exists","path":{"alias":"r","property":"x"}}),
            ),
            bind(4, &date, if_op(2, target("clamp"), target("reject"))),
            bind(
                5,
                &date,
                json!({"kind":"declassify","rule":"public_date","value":4}),
            ),
        ],
        5,
    );
    assert_eq!(
        eval(&json!({"program":p,"reads":{"r":{"x":false}}})),
        "2024-02-29"
    );
    assert_eq!(trap(&p), "date-overflow");

    // Half-open Instant interval overlap: touching, overlap, disjoint, and
    // zero/reversed endpoints on either side without short-circuit bypass.
    let instant = json!({"kind":"instant"});
    let names = ["aStart", "aEnd", "bStart", "bEnd"];
    let overlap_op = json!({"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3});
    let overlap = param_program(
        &names.map(|name| (name, &instant)),
        &[bind(4, &boolean(), overlap_op)],
        4,
    );
    for (a_start, a_end, b_start, b_end, want) in [
        ("10", "20", "20", "30", Ok(false)),
        ("20", "30", "10", "20", Ok(false)),
        (
            "2024-02-01T00:00:00Z",
            "2024-02-02T00:00:00Z",
            "2024-02-02T00:00:00Z",
            "2024-02-03T00:00:00Z",
            Ok(false),
        ),
        ("-30", "-20", "-20", "-10", Ok(false)),
        ("10", "25", "20", "30", Ok(true)),
        ("20", "30", "10", "25", Ok(true)),
        (
            "2024-02-01T00:00:00Z",
            "2024-02-02T00:00:00.000000001Z",
            "2024-02-02T00:00:00Z",
            "2024-02-03T00:00:00Z",
            Ok(true),
        ),
        ("10", "20", "10", "20", Ok(true)),
        ("10", "30", "15", "20", Ok(true)),
        ("15", "20", "10", "30", Ok(true)),
        ("-30", "-15", "-20", "-10", Ok(true)),
        ("10", "20", "30", "40", Ok(false)),
        ("30", "40", "10", "20", Ok(false)),
        ("10", "10", "20", "30", Err("invalid-interval")),
        ("25", "25", "20", "30", Err("invalid-interval")),
        ("10", "20", "30", "30", Err("invalid-interval")),
        ("30", "40", "10", "10", Err("invalid-interval")),
        ("10", "30", "20", "20", Err("invalid-interval")),
        ("10", "10", "20", "20", Err("invalid-interval")),
        ("20", "10", "30", "40", Err("invalid-interval")),
        ("30", "10", "15", "25", Err("invalid-interval")),
        ("10", "20", "40", "30", Err("invalid-interval")),
        ("30", "40", "20", "10", Err("invalid-interval")),
        ("15", "25", "30", "10", Err("invalid-interval")),
        ("20", "10", "40", "30", Err("invalid-interval")),
        ("-10", "-20", "-30", "-25", Err("invalid-interval")),
    ] {
        let input = json!({"aStart": a_start, "aEnd": a_end, "bStart": b_start, "bEnd": b_end});
        check(
            &json!({"program":overlap,"input":input}),
            want.map(Value::Bool),
        );
    }

    // Non-Instant operands trap type.
    let bad_ty = program(
        &[
            constant(0, &date, "date", json!("2024-02-01")),
            constant(1, &date, "date", json!("2024-02-02")),
            bind(
                2,
                &boolean(),
                json!({"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":0,"bEnd":1}),
            ),
        ],
        2,
    );
    assert_eq!(trap(&bad_ty), "type");
}

#[test]
fn checked_arithmetic_and_signed_ties() {
    for (mode, expected) in [
        ("half_even", "-2"),
        ("toward_zero", "-2"),
        ("floor", "-3"),
        ("half_away_from_zero", "-3"),
    ] {
        let p = program(
            &[
                constant(0, &int(), "int", json!(-5)),
                constant(1, &int(), "int", json!(2)),
                bind(
                    2,
                    &dec(0),
                    json!({"kind":"div","num":0,"den":1,"scale":0,"rounding":mode}),
                ),
            ],
            2,
        );
        assert_eq!(eval(&p), expected);
    }
    let p = program(
        &[
            constant(0, &int(), "int", json!(i64::MIN.to_string())),
            bind(1, &int(), json!({"kind":"un","fun":"abs","arg":0})),
        ],
        1,
    );
    assert_eq!(trap(&p), "overflow");
}

#[test]
fn collect_checks_optional_patterns_guards_and_order() {
    let optional = opt(&int());
    let list = list_of(3, &int());
    let pick = |pat: Value, n| arm(pat, block(&[constant(4, &int(), "int", json!(n))], 4));
    let mut never = pick(wild(), 7);
    never["guard"] = block(&[constant(3, &boolean(), "bool", json!(false))], 3);
    let mut p = program(
        &[
            bind(
                0,
                &optional,
                json!({"kind":"read","path":{"alias":"r","hops":["lot"],"property":"n"}}),
            ),
            bind(1, &list, match_op(0)),
        ],
        1,
    );
    p["tables"] = json!([{"columns":[optional],"hitPolicy":"collect","arms":[
        pick(json!({"kind":"none"}), 0),
        never,
        pick(json!({"kind":"some","inner":{"kind":"int-range","lo":1,"hi":2}}), 1),
        pick(wild(), 2)
    ]}]);
    assert_eq!(eval(&p), json!([0, 2]));
    assert_eq!(
        eval(&json!({"program":p,"reads":{"r":{"lot":{"n":2}}}})),
        json!([1, 2])
    );
}

#[test]
fn typed_text_ops_enforce_unicode_scalars_limits_types_and_costs() {
    let wide = text(128);
    let trim_op = |arg: u32| json!({"kind":"un","fun":"trim","arg":arg});
    let take_op = |count: Value| json!({"kind":"take","text":0,"count":count});

    // UnOp::Trim: ASCII and Unicode whitespace, cost accounting, and narrow output bound.
    let mut trim = param_program(&[("s", &wide)], &[bind(1, &wide, trim_op(0))], 1);
    for (input, expected) in [
        ("  hello  ", "hello"),
        ("\t\r\n\u{00a0}hi there\u{2003}\n", "hi there"),
        ("   \u{00a0}\t ", ""),
        ("", ""),
    ] {
        let req = json!({"program":trim,"input":{"s":input}});
        check_fuel(&req, 5, Ok(json!(expected)));
    }
    trim["body"]["lets"][1]["ty"] = text(3);
    check(
        &json!({"program":trim,"input":{"s":"  abcd  "}}),
        Err("text-too-long"),
    );

    // Op::StartsWith: exact UTF-8 prefix matching and weighted fuel cost.
    let starts_op = json!({"kind":"starts-with","text":0,"prefix":1});
    let starts = param_program(
        &[("s", &wide), ("p", &text(64))],
        &[bind(2, &boolean(), starts_op)],
        2,
    );
    for (s, p, expected) in [
        ("Hello, World!", "Hello", true),
        ("Hello, World!", "World", false),
        ("Hello", "", true),
        ("", "", true),
        ("hi", "high", false),
        ("élan", "é", true),
        ("élan", "e", false),
    ] {
        let req = json!({"program":starts,"input":{"s":s,"p":p}});
        check_fuel(&req, 8, Ok(json!(expected)));
    }

    // Op::Take: Unicode scalar prefix, static <= 16384 admission, and narrowed output bound.
    for (s, count, out_max, want) in [
        ("a😀éz", 0, 128, Ok("")),
        ("a😀éz", 2, 128, Ok("a😀")),
        ("a😀éz", 10, 128, Ok("a😀éz")),
        ("e\u{0301}x", 1, 128, Ok("e")),
        ("e\u{0301}x", 2, 128, Ok("e\u{0301}")),
        ("ok", 16_384, 128, Ok("ok")),
        ("😀😀", 2, 4, Err("text-too-long")),
        ("x", 16_385, 128, Err("type")),
    ] {
        let take = param_program(
            &[("s", &wide)],
            &[bind(1, &text(out_max), take_op(json!(count)))],
            1,
        );
        check(
            &json!({"program":take,"input":{"s":s}}),
            want.map(Value::from),
        );
    }

    // Static admission rejects count > 16384 even inside an untaken branch; malformed counts
    // are invalid IR.
    let ok = constant(1, &wide, "text", json!("ok"));
    let over = json!({"kind":"take","text":1,"count":16_385});
    let untaken_take = untaken(
        std::slice::from_ref(&ok),
        2,
        &wide,
        &[bind(3, &wide, over)],
        3,
    );
    assert_eq!(trap(&untaken_take), "type");
    for bad_count in [json!(-1), json!("5"), json!(1.5)] {
        let op = json!({"kind":"take","text":1,"count":bad_count});
        assert_eq!(
            trap(&program(&[ok.clone(), bind(2, &wide, op)], 2)),
            "invalid-ir"
        );
    }

    // Chained take -> trim uses take's narrowed bound min(1024, 4*4) = 16 bytes (weight 1).
    let wide_1k = text(1024);
    let chained = param_program(
        &[("s", &wide_1k)],
        &[
            bind(1, &wide_1k, take_op(json!(4))),
            bind(2, &wide_1k, trim_op(1)),
        ],
        2,
    );
    let req = json!({"program":chained,"input":{"s":" abcd"}});
    check_fuel(&req, 5, Ok(json!("abc")));

    // Non-Text operands (including Currency) trap type across trim, starts-with, and take.
    let currency = json!({"kind":"currency"});
    for (op, out_ty) in [
        (trim_op(0), wide.clone()),
        (json!({"kind":"starts-with","text":0,"prefix":0}), boolean()),
        (take_op(json!(2)), wide),
    ] {
        let bad = param_program(&[("c", &currency)], &[bind(1, &out_ty, op)], 1);
        check(&json!({"program":bad,"input":{"c":"USD"}}), Err("type"));
    }
}

#[test]
fn typed_temporal_ops_and_pinned_2025b_dst_resolution() {
    const GAP: &str = "nonexistent-local-time";
    const FOLD: &str = "ambiguous-local-time";
    const BAD_LOCAL: &str = "invalid-local-timestamp";
    const BAD_ZONE: &str = "invalid-timezone";
    const CAIRO: &str = "Africa/Cairo";
    const LORD_HOWE: &str = "Australia/Lord_Howe";
    let date = json!({"kind":"date"});
    let instant = json!({"kind":"instant"});
    let text64 = text(64);
    let (max, min) = (i64::MAX.to_string(), i64::MIN.to_string());

    // DaysBetween: signed to - from across Gregorian leap boundaries and full 0001..9999 span.
    let days_between = param_program(
        &[("from", &date), ("to", &date)],
        &[bind(
            2,
            &int(),
            json!({"kind":"days-between","from":0,"to":1}),
        )],
        2,
    );
    for (from, to, expected) in [
        ("1900-02-28", "1900-03-01", 1_i64),
        ("2000-02-28", "2000-03-01", 2),
        ("2000-03-01", "2000-02-28", -2),
        ("2100-02-28", "2100-03-01", 1),
        ("2024-02-29", "2024-02-29", 0),
        ("0001-01-01", "9999-12-31", 3_652_058),
        ("9999-12-31", "0001-01-01", -3_652_058),
    ] {
        let req = json!({"program":days_between,"input":{"from":from,"to":to}});
        assert_eq!(eval(&req), json!(expected));
    }

    // AddDays: signed calendar shifts and DateOverflow outside 0001..=9999.
    let add_days = param_program(
        &[("d", &date), ("n", &int())],
        &[bind(2, &date, json!({"kind":"add-days","date":0,"days":1}))],
        2,
    );
    for (d, n, want) in [
        ("2000-02-28", json!(1), Ok("2000-02-29")),
        ("1900-02-28", json!(1), Ok("1900-03-01")),
        ("2100-03-01", json!(-1), Ok("2100-02-28")),
        ("0001-01-01", json!(3_652_058), Ok("9999-12-31")),
        ("9999-12-31", json!(-3_652_058), Ok("0001-01-01")),
        ("0001-01-01", json!(-1), Err("date-overflow")),
        ("9999-12-31", json!(1), Err("date-overflow")),
        ("2025-01-01", json!(max), Err("date-overflow")),
        ("2025-01-01", json!(min), Err("date-overflow")),
    ] {
        let req = json!({"program":add_days,"input":{"d":d,"n":n}});
        check(&req, want.map(Value::from));
    }

    // AddSeconds: exact nanosecond preservation and UTC 0001..=9999 bounds.
    let add_secs = param_program(
        &[("t", &instant), ("s", &int())],
        &[bind(
            2,
            &instant,
            json!({"kind":"add-seconds","instant":0,"seconds":1}),
        )],
        2,
    );
    for (t, s, want) in [
        (
            "2025-03-09T05:00:00Z",
            json!(86_400),
            Ok("1741582800000000000"),
        ),
        (
            "9999-12-31T23:59:58.999999999Z",
            json!(1),
            Ok("253402300799999999999"),
        ),
        (
            "0001-01-01T00:00:00Z",
            json!(0),
            Ok("-62135596800000000000"),
        ),
        ("0001-01-01T00:00:00Z", json!(-1), Err("date-overflow")),
        ("9999-12-31T23:59:59Z", json!(1), Err("date-overflow")),
        (
            "9999-12-31T23:59:59.000000001Z",
            json!(1),
            Err("date-overflow"),
        ),
        ("2025-01-01T00:00:00Z", json!(max), Err("date-overflow")),
        ("2025-01-01T00:00:00Z", json!(min), Err("date-overflow")),
    ] {
        let req = json!({"program":add_secs,"input":{"t":t,"s":s}});
        check(&req, want.map(Value::from));
    }

    // ResolveLocalTimestamp: pinned 2025b DST gaps/folds, future POSIX rules,
    // invalid inputs, UTC 0001..=9999 shift bounds, and exact fuel weight.
    let dst_enum = enum_of(&["reject", "earlier", "later"]);
    let resolve = param_program(
        &[("local", &text64), ("zone", &text64), ("policy", &dst_enum)],
        &[bind(3, &instant, resolve_op(0, 1, 2))],
        3,
    );
    for (local, zone, policy, want) in [
        // Unambiguous + fractional seconds + pinned 2025b Edmonton check.
        (
            "2025-01-15T09:00:00.123456789",
            "UTC",
            "reject",
            Ok("1736931600123456789"),
        ),
        (
            "2026-12-31T23:30:00",
            "America/Edmonton",
            "reject",
            Ok("1798785000000000000"),
        ),
        // Cairo midnight spring gap and adjacent valid instants.
        (
            "2025-04-24T23:59:59.5",
            CAIRO,
            "reject",
            Ok("1745531999500000000"),
        ),
        (
            "2025-04-25T01:00:00",
            CAIRO,
            "reject",
            Ok("1745532000000000000"),
        ),
        ("2025-04-25T00:00:00", CAIRO, "reject", Err(GAP)),
        ("2025-04-25T00:59:59.999999999", CAIRO, "earlier", Err(GAP)),
        ("2025-04-25T00:30:00", CAIRO, "later", Err(GAP)),
        // New York spring gap always refused across all policies.
        ("2025-03-09T02:30:00", NY, "reject", Err(GAP)),
        ("2025-03-09T02:30:00", NY, "earlier", Err(GAP)),
        ("2025-03-09T02:30:00", NY, "later", Err(GAP)),
        // New York fall-back fold (60 min) and Lord Howe fold (30 min).
        ("2025-11-02T01:30:00", NY, "reject", Err(FOLD)),
        (
            "2025-11-02T01:30:00",
            NY,
            "earlier",
            Ok("1762061400000000000"),
        ),
        (
            "2025-11-02T01:30:00",
            NY,
            "later",
            Ok("1762065000000000000"),
        ),
        ("2025-04-06T01:45:00", LORD_HOWE, "reject", Err(FOLD)),
        (
            "2025-04-06T01:45:00",
            LORD_HOWE,
            "earlier",
            Ok("1743864300000000000"),
        ),
        (
            "2025-04-06T01:45:00",
            LORD_HOWE,
            "later",
            Ok("1743866100000000000"),
        ),
        ("2025-10-05T02:15:00", LORD_HOWE, "later", Err(GAP)),
        // Future POSIX V3 footers (all-year DST, negative hour, >24h).
        (
            "2088-12-31T23:30:00",
            "Africa/Casablanca",
            "reject",
            Ok("3755370600000000000"),
        ),
        (
            "2090-03-25T22:30:00",
            "America/Godthab",
            "reject",
            Ok("3794171400000000000"),
        ),
        ("2090-03-25T23:30:00", "America/Godthab", "reject", Err(GAP)),
        ("2090-03-25T02:30:00", "Asia/Gaza", "reject", Err(GAP)),
        // UTC 0001..=9999 shift bounds.
        (
            "0001-01-01T00:30:00",
            "Etc/GMT-5",
            "reject",
            Err("date-overflow"),
        ),
        (
            "9999-12-31T23:30:00",
            "Etc/GMT+5",
            "reject",
            Err("date-overflow"),
        ),
        (
            "9999-12-31T18:59:59",
            "Etc/GMT+5",
            "reject",
            Ok("253402300799000000000"),
        ),
        // Malformed local timestamps, invalid zones, and invalid policy texts.
        ("2025-01-15T09:00:00Z", "UTC", "reject", Err(BAD_LOCAL)),
        ("2025-01-15T09:00:00+00:00", "UTC", "reject", Err(BAD_LOCAL)),
        ("2025-01-15t09:00:00", "UTC", "reject", Err(BAD_LOCAL)),
        ("0000-01-01T00:00:00", "UTC", "reject", Err(BAD_LOCAL)),
        ("2025-02-29T00:00:00", "UTC", "reject", Err(BAD_LOCAL)),
        ("2025-01-15T23:59:60", "UTC", "reject", Err(BAD_LOCAL)),
        ("2025-01-15T09:00:00.", "UTC", "reject", Err(BAD_LOCAL)),
        (
            "2025-01-15T09:00:00.1234567890",
            "UTC",
            "reject",
            Err(BAD_LOCAL),
        ),
        (
            "2025-01-15T09:00:00",
            "Mars/Olympus",
            "reject",
            Err(BAD_ZONE),
        ),
        ("2025-01-15T09:00:00", "Factory", "reject", Err(BAD_ZONE)),
        (
            "2025-01-15T09:00:00",
            "america/new_york",
            "reject",
            Err(BAD_ZONE),
        ),
        ("2025-01-15T09:00:00", "UTC", "shift", Err("out-of-range")),
        ("2025-01-15T09:00:00", "UTC", "", Err("out-of-range")),
    ] {
        let input = json!({"local": local, "zone": zone, "policy": policy});
        let req = json!({"program": resolve, "input": input});
        check_fuel(&req, 25, want.map(Value::from));
    }

    // End-to-end composition: adding 86400 physical seconds across NY spring-forward lands at 01:00.
    let composed = program(
        &[
            constant(0, &text64, "text", json!("2025-03-09T00:00:00")),
            constant(1, &text64, "text", json!("2025-03-10T01:00:00")),
            constant(2, &text64, "text", json!(NY)),
            constant(3, &text(16), "text", json!("reject")),
            constant(4, &int(), "int", json!(86_400)),
            bind(5, &instant, resolve_op(0, 2, 3)),
            bind(
                6,
                &instant,
                json!({"kind":"add-seconds","instant":5,"seconds":4}),
            ),
            bind(7, &instant, resolve_op(1, 2, 3)),
            bind(
                8,
                &boolean(),
                json!({"kind":"bin","fun":"eq","lhs":6,"rhs":7}),
            ),
        ],
        8,
    );
    assert_eq!(eval(&composed), json!(true));

    // Wrong-type operands trap type across days-between, add-days, add-seconds, and resolve.
    for (op, out_ty) in [
        (json!({"kind":"days-between","from":0,"to":1}), int()),
        (json!({"kind":"add-days","date":0,"days":2}), date.clone()),
        (
            json!({"kind":"add-seconds","instant":0,"seconds":2}),
            instant.clone(),
        ),
        (resolve_op(0, 1, 2), instant),
    ] {
        let bad = program(
            &[
                constant(0, &date, "date", json!("2025-01-01")),
                constant(1, &int(), "int", json!(1)),
                constant(2, &dec(1), "decimal", json!("1.0")),
                bind(3, &out_ty, op),
            ],
            3,
        );
        assert_eq!(trap(&bad), "type");
    }
}

#[test]
fn resolve_local_timestamp_validates_enum_dst_policies_including_dormant_branches() {
    const BASE: &str = "2025-01-15T09:00:00";
    let instant = json!({"kind":"instant"});
    let (text16, text64) = (text(16), text(64));
    let dst_enum = enum_of(&["reject", "earlier", "later"]);
    let bad_enum = enum_of(&["reject", "shift"]);
    let opt_dst = opt(&dst_enum);
    let list_dst = list_of(4, &dst_enum);
    let txt = |id, ty: &Value, s: &str| constant(id, ty, "text", json!(s));
    let resolve = |id, local, zone, policy| bind(id, &instant, resolve_op(local, zone, policy));
    let truth = |id, value: bool| constant(id, &boolean(), "bool", json!(value));

    // Valid constant text literals (even with wider maxBytes) and non-empty Enum subset
    // literals keep policy weight 1.
    for (policy, want) in [
        (txt(2, &text64, "reject"), Err("ambiguous-local-time")),
        (txt(2, &text64, "earlier"), Ok("1762061400000000000")),
        (txt(2, &text64, "later"), Ok("1762065000000000000")),
        (
            constant(2, &enum_of(&["earlier", "later"]), "enum", json!("later")),
            Ok("1762065000000000000"),
        ),
    ] {
        let prog = program(
            &[
                txt(0, &text64, "2025-11-02T01:30:00"),
                txt(1, &text64, NY),
                policy,
                resolve(3, 0, 1, 2),
            ],
            3,
        );
        check_fuel(&prog, 25, want.map(Value::from));
    }

    let prelude = [
        txt(1, &text64, BASE),
        txt(2, &text64, "UTC"),
        txt(3, &text16, "reject"),
    ];
    let active = |lets: &[Value], result| {
        let mut all = prelude.to_vec();
        all.extend_from_slice(lets);
        program(&all, result)
    };
    let dormant = |lets: &[Value], result| {
        let mut all = vec![truth(0, false)];
        all.extend_from_slice(&prelude);
        let fallback = block(&[resolve(7, 1, 2, 3)], 7);
        all.push(bind(4, &instant, if_op(0, block(lets, result), fallback)));
        program(&all, 4)
    };
    let matched = |extra: &[Value], id, arms: &[Value]| {
        let mut all = vec![truth(0, true)];
        all.extend_from_slice(&prelude);
        all.extend_from_slice(extra);
        all.push(bind(id, &instant, match_op(0)));
        let mut p = program(&all, id);
        p["tables"] = json!([table("first", arms)]);
        p
    };
    let folded = |list_ty: &Value, step: Value| {
        let step = block(&[bind(9, &instant, step)], 9);
        active(
            &[
                resolve(4, 1, 2, 3),
                bind(5, list_ty, json!({"kind":"list","items":[]})),
                bind(6, &instant, fold_op(5, 4, 7, 8, step)),
            ],
            6,
        )
    };
    let resolves_first = |id| arm(is_true(), block(&[resolve(id, 1, 2, 3)], id));

    // Dynamic Text params/reads, invalid text literals, invalid Enum members, and mistyped or
    // undeclared params are rejected on active and dormant paths.
    let read = |property: &str| json!({"kind":"read","path":{"alias":"row","property":property}});
    let none = json!([]);
    let declared = |ty: &Value| json!([{"name":"policy","ty":ty}]);
    let mut policies = vec![
        (bind(5, &text16, read("dst_policy")), none.clone(), "type"),
        (param(5, &text16, 0), declared(&text16), "type"),
        (param(5, &dst_enum, 0), declared(&text16), "type"),
        (param(5, &dst_enum, 0), declared(&bad_enum), "type"),
        (param(5, &dst_enum, 0), none.clone(), "param"),
    ];
    for lit in ["shift", "REJECT", ""] {
        policies.push((txt(5, &text16, lit), none.clone(), "type"));
    }
    for members in [
        &["reject", "shift"][..],
        &["open", "closed"],
        &[],
        &["REJECT"],
        &[""],
    ] {
        let first = bind(5, &enum_of(members), read("dst_policy"));
        policies.push((first, none.clone(), "type"));
    }
    for (first, params, code) in policies {
        let lets = [first, resolve(6, 1, 2, 5)];
        for mut prog in [active(&lets, 6), dormant(&lets, 6)] {
            prog["params"] = params.clone();
            let reads = json!({"row":{"dst_policy":"reject"}});
            let req = json!({"program":prog,"input":{"policy":"reject"},"reads":reads});
            assert_eq!(trap(&req), code);
        }
    }

    // Bad persisted Enum literal, unmatched Match arm, and empty-list Fold step are rejected.
    let shift = constant(5, &dst_enum, "enum", json!("shift"));
    let bad_member = constant(4, &bad_enum, "enum", json!("reject"));
    let bad_arm = arm(wild(), block(&[resolve(7, 1, 2, 4)], 7));
    for prog in [
        dormant(&[shift, resolve(6, 1, 2, 5)], 6),
        matched(&[bad_member], 5, &[resolves_first(6), bad_arm]),
        folded(&list_of(4, &bad_enum), resolve_op(1, 2, 8)),
    ] {
        assert_eq!(trap(&prog), "type");
    }

    // Absent env entries for local, zone, or policy trap unbound across active and dormant scopes.
    for bad in [
        resolve_op(99, 2, 3),
        resolve_op(1, 99, 3),
        resolve_op(1, 2, 99),
    ] {
        let bad_at = |id| bind(id, &instant, bad.clone());
        let mut guarded = arm(wild(), block(&[resolve(8, 1, 2, 3)], 8));
        guarded["guard"] = block(&[bad_at(6), truth(7, true)], 7);
        let mut orphan = active(&[resolve(4, 1, 2, 3)], 4);
        let mut orphan_lets = prelude.to_vec();
        orphan_lets.push(bad_at(5));
        orphan["tables"] = json!([table("first", &[arm(wild(), block(&orphan_lets, 5))])]);
        let bad_body = arm(wild(), block(&[bad_at(6)], 6));
        for prog in [
            active(&[bad_at(4)], 4),
            dormant(&[bad_at(5)], 5),
            matched(&[], 4, &[resolves_first(5), bad_body]),
            matched(&[], 4, &[resolves_first(5), guarded]),
            orphan,
            folded(&list_dst, bad.clone()),
        ] {
            assert_eq!(trap(&prog), "unbound");
        }
    }
    let sibling = program(
        &[
            truth(0, true),
            txt(1, &text64, BASE),
            txt(2, &text64, "UTC"),
            bind(
                4,
                &instant,
                if_op(
                    0,
                    block(&[txt(5, &text16, "reject"), resolve(6, 1, 2, 5)], 6),
                    block(&[resolve(7, 1, 2, 5)], 7),
                ),
            ),
        ],
        4,
    );
    assert_eq!(trap(&sibling), "unbound");

    // Valid enclosing scopes and declared params pass in guards, arm bodies, other tables, and
    // fold steps.
    let params = [
        ("local", &text64),
        ("zone", &text64),
        ("policy", &dst_enum),
        ("policies", &list_dst),
    ];
    let rebound = |id| {
        let lets = [
            param(id, &text64, 0),
            param(id + 1, &text64, 1),
            param(id + 2, &dst_enum, 2),
            resolve(id + 3, id, id + 1, id + 2),
        ];
        block(&lets, id + 3)
    };
    let mut guarded = arm(is_true(), block(&[resolve(8, 0, 1, 2)], 8));
    guarded["guard"] = block(&[resolve(6, 0, 1, 2), truth(7, true)], 7);
    let mut enclosing_match = param_program(
        &params,
        &[truth(4, true), bind(5, &instant, match_op(4))],
        5,
    );
    enclosing_match["tables"] = json!([
        table("first", &[guarded, arm(wild(), rebound(9))]),
        table("first", &[arm(wild(), rebound(13))])
    ]);
    let step = block(&[resolve(8, 0, 1, 7)], 8);
    let enclosing_fold = param_program(
        &params,
        &[
            resolve(4, 0, 1, 2),
            bind(5, &instant, fold_op(3, 4, 6, 7, step)),
        ],
        5,
    );
    let input =
        json!({"local":"2025-11-02T01:30:00","zone":NY,"policy":"earlier","policies":["later"]});
    for (prog, want) in [
        (enclosing_match, "1762061400000000000"),
        (enclosing_fold, "1762065000000000000"),
    ] {
        assert_eq!(eval(&json!({"program":prog,"input":input})), want);
    }

    // Persisted enum values and container shapes validate on dormant reads without extra reads
    // or branch eval (3 fuel units: the read, the If, and the fallback constant).
    let dormant_row = |then: &[Value]| {
        let mut lets = vec![bind(2, &text64, read("local_at"))];
        lets.extend_from_slice(then);
        lets.push(truth(6, false));
        let branch = if_op(0, block(&lets, 6), block(&[truth(7, true)], 7));
        program(
            &[
                bind(0, &boolean(), read("active")),
                bind(1, &boolean(), branch),
            ],
            1,
        )
    };
    let ny = txt(3, &text64, NY);
    let resolve_row = dormant_row(&[
        ny.clone(),
        bind(4, &dst_enum, read("dst_policy")),
        resolve(5, 2, 3, 4),
    ]);
    let opt_row = dormant_row(&[ny, bind(4, &opt_dst, read("dst_policy"))]);
    let mut rows = vec![
        (&resolve_row, json!({"dst_policy":"reject"}), Ok(true)),
        (&resolve_row, json!({}), Ok(true)),
        (
            &resolve_row,
            json!({"dst_policy":"shift"}),
            Err("out-of-range"),
        ),
        (&opt_row, json!({"dst_policy":null}), Ok(true)),
        (&opt_row, json!({"dst_policy":"shift"}), Err("out-of-range")),
    ];
    let opt_list_dst = opt(&list_dst);
    let rec_dst = json!({"kind":"record","members":{"note":text16,"policy":dst_enum}});
    let opt_rec_dst = opt(&rec_dst);
    let shapes = [
        (&list_dst, json!(["reject", "earlier"]), Ok(true)),
        (&list_dst, json!(["reject", "shift"]), Err("out-of-range")),
        (&list_dst, json!("reject"), Err("type")),
        (&list_dst, json!(null), Err("type")),
        (&opt_list_dst, json!(null), Ok(true)),
        (&opt_list_dst, json!({}), Err("type")),
        (&rec_dst, json!({"note":"ok","policy":"later"}), Ok(true)),
        (
            &rec_dst,
            json!({"note":"ok","policy":"shift"}),
            Err("out-of-range"),
        ),
        (&rec_dst, json!({"note":"ok"}), Err("type")),
        (
            &rec_dst,
            json!({"note":"ok","policy":"later","extra":1}),
            Err("type"),
        ),
        (&rec_dst, json!("not-a-record"), Err("type")),
        (&opt_rec_dst, json!(null), Ok(true)),
        (&opt_rec_dst, json!([]), Err("type")),
    ];
    let shape_progs: Vec<Value> = shapes
        .iter()
        .map(|(shape_ty, _, _)| {
            dormant_row(&[
                bind(3, shape_ty, read("shape")),
                bind(4, &opt_dst, json!({"kind":"const","value":{"kind":"none"}})),
                bind(5, &dst_enum, json!({"kind":"unwrap","value":4})),
            ])
        })
        .collect();
    for (prog, (_, raw, want)) in shape_progs.iter().zip(shapes) {
        rows.push((prog, json!({"shape":raw}), want));
    }
    for (prog, mut row, want) in rows {
        row["active"] = json!(false);
        let req = json!({"program":prog,"reads":{"row":row}});
        check_used(&req, 3, want.map(Value::Bool));
    }

    // Persisted settings validate enum values and shapes on dormant branches too.
    let read_setting = json!({"kind":"read-setting","key":"dst","asOf":null});
    for (ty, raw, code) in [
        (&dst_enum, json!("shift"), "out-of-range"),
        (&list_dst, json!("not-a-list"), "type"),
        (&rec_dst, json!({"note":"ok"}), "type"),
    ] {
        let then = block(&[bind(2, ty, read_setting.clone()), truth(3, false)], 3);
        let branch = if_op(0, then, block(&[truth(4, true)], 4));
        let prog = program(&[truth(0, false), bind(1, &boolean(), branch)], 1);
        let setting = json!({"key":"dst","effectiveFrom":"2025-01-01","type":ty,"value":raw});
        let req = json!({"program":prog,"settings":[setting],"today":"2025-06-01"});
        assert_eq!(trap(&req), code);
    }
}

#[test]
fn list_concat_enforces_bounds_canonical_bytes_order_and_traps() {
    // Order preservation, empty operands, duplicates, and static left.weight + right.weight fuel
    // on top of the reference 1-unit per-binding convention (3 + 5 + 5 = 13).
    let ints4 = list_of(4, &int());
    let basic = concat_prog(&ints4, &ints4, &ints4);
    for (a, b, want) in [
        (json!([]), json!([]), json!([])),
        (json!([]), json!([1, 2]), json!([1, 2])),
        (json!([1, 2]), json!([]), json!([1, 2])),
        (json!([1, 2]), json!([3, 1]), json!([1, 2, 3, 1])),
    ] {
        check_fuel(&ab(&basic, a, b), 13, Ok(want));
    }

    // Self-concatenation (lhs == rhs) preserves order, duplicates, and charges 2 + 5 + 5 = 12.
    let self_cat = param_program(&[("a", &ints4)], &[bind(1, &ints4, concat(0, 0))], 1);
    let req = json!({"program":self_cat,"input":{"a":[1, 2]}});
    check_fuel(&req, 12, Ok(json!([1, 2, 1, 2])));

    // Declared maxLen and hard 10_000 item ceiling enforced before copying.
    let in_ty = list_of(10_000, &int());
    for (max, left, right, accepted) in [
        (0, 0, 0, true),
        (3, 2, 1, true),
        (3, 2, 2, false),
        (20_000, 5_000, 5_000, true),
        (20_000, 5_000, 5_001, false),
    ] {
        let p = concat_prog(&in_ty, &in_ty, &list_of(max, &int()));
        let req = ab(&p, json!(vec![7; left]), json!(vec![7; right]));
        check_len(&req, gate(accepted, left + right, "list-too-long"));
    }

    // Aggregate 1 MiB canonical byte bound and later-element trap precedence across lhs ++ rhs.
    let wide = text(400_000);
    let elem = text(350_000);
    let in_pair = list_of(2, &wide);
    let bounded = concat_prog(&in_pair, &in_pair, &list_of(4, &elem));
    for (len, tail, want) in BYTE_BOUND {
        let (a, b) = ("x".repeat(len), "y".repeat(tail));
        check_len(&ab(&bounded, json!([a, a]), json!([a, b])), want);
    }

    // Item-count overflow traps list-too-long before inspecting elements.
    let over_count = concat_prog(&list_of(1, &wide), &list_of(1, &wide), &list_of(1, &elem));
    let req = ab(
        &over_count,
        json!(["x".repeat(350_000)]),
        json!(["y".repeat(350_001)]),
    );
    check(&req, Err("list-too-long"));

    // Control-character escaping (6-byte) at exact 1 MiB across lhs ++ rhs.
    let full_text = text(1_048_576);
    let one_text = list_of(1, &full_text);
    let esc_cat = concat_prog(&one_text, &one_text, &list_of(2, &full_text));
    let s1 = "\u{001f}".repeat(87_380);
    let s2 = "\u{001f}".repeat(87_381);
    for (suffix, want) in [("abc", Ok(2)), ("abcd", Err("list-too-long"))] {
        let req = ab(&esc_cat, json!([s1]), json!([format!("{s2}{suffix}")]));
        check_len(&req, want);
    }

    // Canonical record sizing with normalized decimals and unquoted integers across lhs ++ rhs.
    let rec = sized_record();
    let rec_cat = concat_prog(&list_of(1, &rec), &list_of(1, &rec), &list_of(2, &rec));
    for (row0, row1, want) in record_pairs() {
        check_len(&ab(&rec_cat, json!([row0]), json!([row1])), want);
    }

    // Nested list canonical byte accounting across lhs ++ rhs.
    let inner = list_of(1, &text(600_000));
    let nested_cat = concat_prog(
        &list_of(1, &inner),
        &list_of(1, &inner),
        &list_of(2, &inner),
    );
    for (tail, want) in [(524_282, Ok(2)), (524_283, Err("list-too-long"))] {
        let req = ab(
            &nested_cat,
            json!([["x".repeat(524_283)]]),
            json!([["y".repeat(tail)]]),
        );
        check_len(&req, want);
    }

    // Wire validation, wrong types, and unbound operands.
    let mut extra = concat(0, 0);
    extra["extra"] = json!(true);
    let bad_wire = program(
        &[
            bind(0, &ints4, json!({"kind":"list","items":[]})),
            bind(1, &ints4, extra),
        ],
        1,
    );
    assert_eq!(trap(&bad_wire), "invalid-ir");
    for (out_ty, lhs, rhs, code) in [
        (int(), 0, 0, "type"),
        (ints4.clone(), 1, 0, "type"),
        (ints4.clone(), 0, 1, "type"),
        (ints4.clone(), 99, 0, "unbound"),
        (ints4, 0, 99, "unbound"),
    ] {
        let p = program(
            &[
                bind(0, &list_of(2, &int()), json!({"kind":"list","items":[]})),
                constant(1, &int(), "int", json!(1)),
                bind(2, &out_ty, concat(lhs, rhs)),
            ],
            2,
        );
        assert_eq!(trap(&p), code);
    }

    // Incompatible list element types are rejected even when both operands are empty, and
    // malformed Quantity UnitRef payloads fail closed as invalid-ir.
    let refusing = |scale, system, code, rounding| {
        let mut q = quantity(scale, system, code);
        q["amount"]["rounding"] = json!(rounding);
        q
    };
    let enum_ab = enum_of(&["a", "b"]);
    let kg2 = refusing(2, "ucum", "kg", "refuse");
    let kg2_qudt = refusing(2, "qudt", "unit:KiloGM", "refuse");
    let g2 = refusing(2, "ucum", "g", "refuse");
    let mut rejected = vec![
        (int(), text(8), int(), "type"),
        (int(), int(), text(8), "type"),
        (dec(2), dec(3), dec(2), "type"),
        (kg2.clone(), g2.clone(), kg2.clone(), "type"),
        (kg2.clone(), kg2.clone(), g2, "type"),
        (kg2.clone(), kg2_qudt.clone(), kg2.clone(), "type"),
        (kg2.clone(), kg2.clone(), kg2_qudt.clone(), "type"),
        (kg2.clone(), kg2.clone(), dec(2), "type"),
        (dec(2), dec(2), kg2.clone(), "type"),
        (opt(&int()), int(), opt(&int()), "type"),
        (text(8), text(8), enum_ab.clone(), "type"),
        (enum_ab.clone(), enum_ab.clone(), text(8), "type"),
        (
            json!({"kind":"record","members":{"a":int()}}),
            json!({"kind":"record","members":{"b":int()}}),
            json!({"kind":"record","members":{"a":int()}}),
            "type",
        ),
    ];
    for bad_qty in malformed_quantities() {
        rejected.push((bad_qty, kg2.clone(), kg2.clone(), "invalid-ir"));
    }
    for (left, right, out, code) in rejected {
        let p = concat_prog(&list_of(2, &left), &list_of(2, &right), &list_of(4, &out));
        check(&ab(&p, json!([]), json!([])), Err(code));
    }

    // Element conformance: integer range narrowing, decimal and quantity rescaling, int->decimal,
    // and option lifting.
    let narrow_int = json!({"kind":"int","lo":0,"hi":4});
    let dec2 =
        |rounding| json!({"kind":"decimal","scale":2,"lo":"-1000","hi":"1000","rounding":rounding});
    let kg3 = refusing(3, "ucum", "kg", "refuse");
    for (elem, out, a, b, want) in [
        (
            int(),
            narrow_int.clone(),
            json!([1, 2]),
            json!([3, 4]),
            Ok(json!([1, 2, 3, 4])),
        ),
        (
            int(),
            narrow_int,
            json!([1, 2]),
            json!([3, 5]),
            Err("out-of-range"),
        ),
        (
            dec(3),
            dec2("half_even"),
            json!(["1.004"]),
            json!(["2.006"]),
            Ok(json!(["1.00", "2.01"])),
        ),
        (
            dec(3),
            dec2("refuse"),
            json!(["1.004"]),
            json!(["2.006"]),
            Err("rounding-required"),
        ),
        (
            int(),
            dec(2),
            json!([1]),
            json!([2]),
            Ok(json!(["1.00", "2.00"])),
        ),
        (
            int(),
            opt(&int()),
            json!([1]),
            json!([2]),
            Ok(json!([1, 2])),
        ),
        (
            kg3,
            refusing(2, "ucum", "kg", "half_even"),
            json!(["1.004"]),
            json!(["2.006"]),
            Ok(json!(["1.00", "2.01"])),
        ),
        (
            kg2.clone(),
            opt(&kg2),
            json!(["1.25"]),
            json!(["2.50"]),
            Ok(json!(["1.25", "2.50"])),
        ),
        (
            kg2_qudt.clone(),
            kg2_qudt,
            json!(["1.25"]),
            json!(["2.50"]),
            Ok(json!(["1.25", "2.50"])),
        ),
    ] {
        let p = concat_prog(&list_of(2, &elem), &list_of(2, &elem), &list_of(4, &out));
        check(&ab(&p, a, b), want);
    }

    // Dormant branch validation: non-list operand, incompatible empty lists, absent operands,
    // and persisted enum lists are rejected statically / via peek_read.
    let int2 = list_of(2, &int());
    let int4 = list_of(4, &int());
    let empty = json!({"kind":"list","items":[]});
    let prelude = [
        bind(1, &int2, empty.clone()),
        constant(2, &int(), "int", json!(1)),
        bind(3, &list_of(2, &text(8)), empty.clone()),
    ];
    for (lhs, rhs, code) in [
        (1, 2, "type"),
        (1, 3, "type"),
        (99, 1, "unbound"),
        (1, 99, "unbound"),
    ] {
        let prog = untaken(&prelude, 4, &int4, &[bind(5, &int4, concat(lhs, rhs))], 5);
        assert_eq!(trap(&prog), code);
    }
    let step = block(&[bind(4, &int4, concat(2, 99))], 4);
    let fold_concat = program(
        &[
            bind(0, &int2, empty.clone()),
            bind(1, &int4, fold_op(0, 0, 2, 3, step)),
        ],
        1,
    );
    assert_eq!(trap(&fold_concat), "unbound");
    let enum_list = list_of(2, &enum_ab);
    let tags = json!({"kind":"read","path":{"alias":"doc","property":"tags"}});
    let enum_concat = untaken(
        &[bind(1, &enum_list, empty)],
        2,
        &enum_list,
        &[bind(3, &enum_list, tags), bind(4, &enum_list, concat(1, 3))],
        4,
    );
    let req = json!({"program":enum_concat,"reads":{"doc":{"tags":["bogus"]}}});
    assert_eq!(trap(&req), "out-of-range");
}

#[test]
fn list_concat_charges_static_weights_narrowed_bounds_and_skips_dormant() {
    // Static composite left.weight + right.weight (plus 3 binding units) under hard limit clamps.
    let rec = json!({"kind":"record","members":{"a":int(),"b":text(64)}});
    let inner_ints = list_of(3, &int());
    for (left, right, [l, r, o], fuel) in [
        (int(), int(), [2, 5, 7], 12),
        (text(1024), text(1024), [0, 0, 0], 5),
        (text(128), text(64), [2, 1, 3], 13),
        (opt(&text(128)), opt(&text(64)), [2, 1, 3], 16),
        (rec.clone(), rec, [2, 1, 3], 17),
        (inner_ints.clone(), inner_ints, [2, 1, 3], 17),
        (int(), int(), [20_000; 3], 20_005),
        (text(2_000_000), text(2_000_000), [1, 1, 2], 32_775),
    ] {
        let p = concat_prog(&list_of(l, &left), &list_of(r, &right), &list_of(o, &left));
        check_fuel(&ab(&p, json!([]), json!([])), fuel, Ok(json!([])));
    }

    // Narrow outputs cannot make wide copies cheap, and out-of-fuel fires before length/element traps.
    let ints4 = list_of(4, &int());
    let wide_to_narrow = concat_prog(&ints4, &ints4, &list_of(1, &int()));
    check_fuel(
        &ab(&wide_to_narrow, json!([]), json!([])),
        13,
        Ok(json!([])),
    );
    let narrow_elem = list_of(8, &json!({"kind":"int","lo":0,"hi":4}));
    let wide_to_narrow_elem = concat_prog(&ints4, &ints4, &narrow_elem);
    for (p, b, code) in [
        (&wide_to_narrow, 2, "list-too-long"),
        (&wide_to_narrow_elem, 9, "out-of-range"),
    ] {
        let mut req = ab(p, json!([1]), json!([b]));
        req["fuel"] = json!(12);
        assert_eq!(trap(&req), "out-of-fuel");
        req["fuel"] = json!(13);
        assert_eq!(trap(&req), code);
    }

    // Dormant branches (untaken If, empty Fold) do not charge ListConcat fuel; taken branch does.
    let big_list = list_of(10_000, &int());
    let boolean = boolean();
    let branch = if_op(
        0,
        block(&[bind(3, &big_list, concat(1, 1))], 3),
        block(&[], 1),
    );
    let branch_prog = param_program(
        &[("take", &boolean), ("big", &big_list)],
        &[bind(2, &big_list, branch)],
        2,
    );
    for (take, fuel, want) in [(false, 3, json!([1])), (true, 20_006, json!([1, 1]))] {
        let req = json!({"program":branch_prog,"input":{"take":take,"big":[1]}});
        check_fuel(&req, fuel, Ok(want));
    }
    let small_list = list_of(2, &int());
    let step = block(&[bind(5, &big_list, concat(3, 1))], 5);
    let empty_fold = param_program(
        &[("items", &small_list), ("big", &big_list)],
        &[bind(2, &big_list, fold_op(0, 1, 3, 4, step))],
        2,
    );
    let req = json!({"program":empty_fold,"input":{"items":[],"big":[7]}});
    check_fuel(&req, 3, Ok(json!([7])));

    // Narrowed bounds from Take -> List -> ListConcat propagate (and empty wide-declared list
    // does not widen the element bound): 6 bindings + 1 (take) + (2 + 1) + (2 + 2) = 14.
    let wide_text = text(1024);
    let wide_text_list = list_of(10, &wide_text);
    let wider_text_list = list_of(20, &wide_text);
    let take_chain = param_program(
        &[("s", &wide_text)],
        &[
            bind(1, &wide_text, json!({"kind":"take","text":0,"count":4})),
            bind(2, &wide_text_list, json!({"kind":"list","items":[1]})),
            bind(3, &wide_text_list, json!({"kind":"list","items":[]})),
            bind(4, &wider_text_list, concat(2, 3)),
            bind(5, &wider_text_list, concat(4, 2)),
        ],
        5,
    );
    let req = json!({"program":take_chain,"input":{"s":"abcdef"}});
    check_fuel(&req, 14, Ok(json!(["abcd", "abcd"])));

    // Narrowed Param -> Declassify -> Record/Field -> narrow-output ListConcat -> ListConcat:
    // 6 bindings + (3 + 3) + (2 + 2) = 16.
    let wide100 = list_of(100, &int());
    let rec_list = json!({"kind":"record","members":{"xs":wide100}});
    let mut propagated = program(
        &[
            param(0, &wide100, 0),
            bind(
                1,
                &wide100,
                json!({"kind":"declassify","rule":"r1","value":0}),
            ),
            bind(2, &rec_list, json!({"kind":"record","fields":{"xs":1}})),
            bind(3, &wide100, json!({"kind":"field","record":2,"field":"xs"})),
            bind(4, &list_of(1, &int()), concat(3, 0)),
            bind(5, &wide100, concat(4, 4)),
        ],
        5,
    );
    propagated["params"] = json!([{"name":"a","ty":small_list}]);
    let req = json!({"program":propagated,"input":{"a":[]}});
    check_fuel(&req, 16, Ok(json!([])));
}

#[test]
fn scaled_binary_wire_semantics_rounding_bounds_and_traps() {
    const MAX96: &str = "79228162514264337593543950335";
    const NEG_MAX96: &str = "-79228162514264337593543950335";
    const E19: &str = "10000000000000000000";
    const NEG_E19: &str = "-10000000000000000000";
    const E28: &str = "10000000000000000000000000000";
    const NEG_E28: &str = "-10000000000000000000000000000";
    const E10: &str = "10000000000";
    const TINY: &str = "0.000000000000000001";
    const ROUND: &str = "rounding-required";
    const AWAY: &str = "half_away_from_zero";
    let wide_dec = |scale: u8| json!({"kind":"decimal","scale":scale,"lo":NEG_MAX96,"hi":MAX96});
    let huge_dec = |scale: u8| {
        json!({
            "kind":"decimal",
            "scale":scale,
            "lo":"-1000000000000000000000000000000",
            "hi":"1000000000000000000000000000000"
        })
    };
    let lit = |id, ty: &Value, raw: &str| {
        if ty["kind"] == "int" {
            constant(id, ty, "int", json!(raw.parse::<i64>().unwrap()))
        } else {
            constant(id, ty, "decimal", json!(raw))
        }
    };
    let pair_of = |lhs: &Value, rhs: &Value, out: &Value, op: Value| {
        binary(lit(0, lhs, "1.00"), lit(1, rhs, "2.00"), out, op)
    };
    let add = |lhs, rhs, scale| scaled("add", lhs, rhs, scale, "refuse");
    let d2 = dec(2);
    let boolean = boolean();

    // Wire decoding: reject non-kebab-case op names, missing/bad rounding, and unknown fields.
    for (field, value) in [
        ("fun", json!("Add")),
        ("fun", json!("sub")),
        ("fun", json!("mul")),
        ("fun", json!("div")),
        ("rounding", Value::Null),
        ("rounding", json!("half-even")),
        ("extra", json!(1)),
    ] {
        let mut op = add(0, 1, 2);
        if value.is_null() {
            op.as_object_mut().unwrap().remove(field);
        } else {
            op[field] = value;
        }
        assert_eq!(trap(&pair_of(&d2, &d2, &d2, op)), "invalid-ir");
    }

    // All four kebab-case ops across all five rounding modes, ties, signs, trailing zeros,
    // scale == 18, exact i128 intermediates (>96-bit) from valid 96-bit operands, 96-bit final
    // range, intermediate overflow, and dividend-overflow-before-zero-divisor precedence.
    let frac_scale = |s: &str| {
        s.split_once('.')
            .map_or(0_u8, |(_, frac)| u8::try_from(frac.len()).unwrap())
    };
    let run_scaled = |fun: &str, lhs: &str, rhs: &str, scale: u8, rounding: &str| {
        binary(
            lit(0, &wide_dec(frac_scale(lhs)), lhs),
            lit(1, &wide_dec(frac_scale(rhs)), rhs),
            &wide_dec(scale),
            scaled(fun, 0, 1, scale, rounding),
        )
    };
    for (fun, lhs, rhs, scale, rounding, want) in [
        ("add", "1.25", "2.75", 2, "refuse", Ok("4.00")),
        ("subtract", "1.25", "2.75", 2, "refuse", Ok("-1.50")),
        ("multiply", "0.5", "0.25", 2, "refuse", Err(ROUND)),
        ("multiply", "0.5", "0.25", 2, "toward_zero", Ok("0.12")),
        ("multiply", "0.5", "0.25", 2, "half_even", Ok("0.12")),
        ("multiply", "0.5", "0.25", 2, AWAY, Ok("0.13")),
        ("multiply", "0.5", "0.25", 2, "floor", Ok("0.12")),
        ("multiply", "-0.5", "0.01", 2, "refuse", Err(ROUND)),
        ("multiply", "-0.5", "0.01", 2, "toward_zero", Ok("0.00")),
        ("multiply", "-0.5", "0.01", 2, "half_even", Ok("0.00")),
        ("multiply", "-0.5", "0.01", 2, AWAY, Ok("-0.01")),
        ("multiply", "-0.5", "0.01", 2, "floor", Ok("-0.01")),
        ("multiply", "-0.15", "0.1", 2, "half_even", Ok("-0.02")),
        ("divide", "1", "4", 2, "refuse", Ok("0.25")),
        ("divide", "1", "3", 2, "refuse", Err(ROUND)),
        ("divide", "1", "3", 2, "toward_zero", Ok("0.33")),
        ("divide", "2", "3", 2, "half_even", Ok("0.67")),
        ("divide", "-1", "3", 2, "toward_zero", Ok("-0.33")),
        ("divide", "-1", "3", 2, "floor", Ok("-0.34")),
        ("divide", "-1", "3", 2, "half_even", Ok("-0.33")),
        ("divide", "1", "-2", 0, "floor", Ok("-1")),
        ("divide", "1", "-2", 0, "half_even", Ok("0")),
        ("divide", "1", "-2", 0, AWAY, Ok("-1")),
        (
            "add",
            "1.0100",
            "0.0000000000000000000",
            2,
            "refuse",
            Ok("1.01"),
        ),
        ("add", "0", TINY, 18, "refuse", Ok(TINY)),
        (
            "add",
            E19,
            NEG_E19,
            18,
            "refuse",
            Ok("0.000000000000000000"),
        ),
        ("add", E28, NEG_E28, 2, "refuse", Ok("0.00")),
        (
            "divide",
            MAX96,
            "10",
            1,
            "refuse",
            Ok("7922816251426433759354395033.5"),
        ),
        ("add", MAX96, "1", 0, "refuse", Err("overflow")),
        ("subtract", NEG_MAX96, "1", 0, "refuse", Err("overflow")),
        ("multiply", E10, "1", 18, "refuse", Err("overflow")),
        ("divide", E10, "0", 18, "refuse", Err("overflow")),
        ("divide", "0", "0", 2, "refuse", Err("div-by-zero")),
        ("divide", "1", "0", 2, "refuse", Err("div-by-zero")),
    ] {
        let prog = json!({"program":run_scaled(fun, lhs, rhs, scale, rounding)});
        check_used(&prog, 3, want.map(Value::from));
    }

    // Operands finer than declared scale always trap rounding-required, regardless of mode.
    for rounding in ["refuse", "toward_zero", "half_even", AWAY, "floor"] {
        let prog = run_scaled("add", "0.001", "1", 2, rounding);
        assert_eq!(trap(&prog), ROUND);
    }

    // Operands outside 96 bits at their declared scale (including cancelling pairs) and final
    // values outside the declared output range overflow.
    let mut overflowing = vec![binary(
        lit(0, &wide_dec(0), MAX96),
        lit(1, &wide_dec(0), "0"),
        &huge_dec(2),
        add(0, 1, 0),
    )];
    for (lhs_scale, lhs, scale) in [
        (0, "79228162514264337593543950336", 0),
        (1, "10000000000000000000000000000.0", 0),
        (2, "10000000000000000000000000000.00", 2),
    ] {
        let rhs = format!("-{lhs}");
        overflowing.push(binary(
            lit(0, &huge_dec(lhs_scale), lhs),
            lit(1, &huge_dec(lhs_scale), rhs.as_str()),
            &wide_dec(scale),
            add(0, 1, scale),
        ));
    }
    overflowing.push(binary(
        lit(0, &huge_dec(29), "0.00000000000000000000000000000"),
        lit(1, &huge_dec(0), "0"),
        &wide_dec(0),
        add(0, 1, 0),
    ));
    for prog in overflowing {
        assert_eq!(trap(&prog), "overflow");
    }

    // Integer operands produce Decimal (never Int, even at scale 0), with 1-unit fuel convention.
    let int_div_dec = binary(
        lit(0, &int(), "7"),
        lit(1, &int(), "2"),
        &dec(0),
        scaled("divide", 0, 1, 0, "half_even"),
    );
    check_fuel(&int_div_dec, 3, Ok(json!("4")));

    // Reject Int (even at scale 0) and every other non-decimal output type.
    for (out_ty, scale) in [
        (int(), 0),
        (int(), 2),
        (opt(&int()), 0),
        (boolean.clone(), 0),
        (opt(&boolean), 2),
        (text(16), 0),
        (json!({"kind":"date"}), 0),
        (json!({"kind":"instant"}), 0),
        (json!({"kind":"duration"}), 0),
        (json!({"kind":"currency"}), 0),
        (enum_of(&["a"]), 0),
        (list_of(2, &dec(0)), 0),
        (json!({"kind":"record","members":{"v":dec(0)}}), 0),
        (json!({"kind":"json-ext"}), 0),
    ] {
        let bad_out = binary(
            lit(0, &int(), "7"),
            lit(1, &int(), "2"),
            &out_ty,
            add(0, 1, scale),
        );
        assert_eq!(trap(&bad_out), "type");
    }

    // Allow optional decimal, optional quantity, matching unit algebra, and legitimate conforming outputs.
    let kg2 = quantity(2, "ucum", "kg");
    let g2 = quantity(2, "ucum", "g");
    let qudt = quantity(2, "qudt", "kg");
    let dec2_even =
        json!({"kind":"decimal","scale":2,"lo":"-1000","hi":"1000","rounding":"half_even"});
    let i = int();
    for (lt, lv, rt, rv, fun, out, want) in [
        (&d2, "1.25", &d2, "2.75", "add", opt(&d2), "4.00"),
        (&d2, "1.25", &d2, "2.75", "add", opt(&opt(&d2)), "4.00"),
        (&kg2, "1.25", &kg2, "2.75", "add", kg2.clone(), "4.00"),
        (&qudt, "1.25", &qudt, "2.75", "add", qudt.clone(), "4.00"),
        (&kg2, "3.50", &kg2, "1.25", "subtract", opt(&kg2), "2.25"),
        (&kg2, "1.50", &i, "3", "multiply", kg2.clone(), "4.50"),
        (&i, "3", &kg2, "1.50", "multiply", opt(&kg2), "4.50"),
        (&kg2, "5.00", &i, "2", "divide", kg2.clone(), "2.50"),
        (&kg2, "5.00", &kg2, "2.00", "divide", d2.clone(), "2.50"),
        (&kg2, "5.00", &kg2, "2.00", "divide", opt(&d2), "2.50"),
    ] {
        let op = scaled(fun, 0, 1, 2, "refuse");
        assert_eq!(
            eval(&binary(lit(0, lt, lv), lit(1, rt, rv), &out, op)),
            want
        );
    }
    for (rhs, op, out, want) in [
        (
            "3",
            scaled("divide", 0, 1, 4, "half_even"),
            dec2_even,
            "0.33",
        ),
        ("2", add(0, 1, 2), opt(&dec(4)), "3.0000"),
    ] {
        assert_eq!(
            eval(&binary(lit(0, &i, "1"), lit(1, &i, rhs), &out, op)),
            want
        );
    }

    // Confirm optional scaled output is wrapped as Some for downstream Option ops.
    let opt_is_some = program(
        &[
            lit(0, &kg2, "1.00"),
            lit(1, &kg2, "2.00"),
            bind(2, &opt(&kg2), add(0, 1, 2)),
            bind(3, &boolean, json!({"kind":"un","fun":"is-some","arg":2})),
        ],
        3,
    );
    assert_eq!(eval(&opt_is_some), json!(true));

    // Reject wrong operand units and wrong output units across all four ops.
    for (lhs_ty, rhs_ty, fun, out_ty) in [
        (&kg2, &g2, "add", kg2.clone()),
        (&kg2, &d2, "add", kg2.clone()),
        (&d2, &kg2, "subtract", kg2.clone()),
        (&kg2, &qudt, "add", kg2.clone()),
        (&kg2, &kg2, "multiply", kg2.clone()),
        (&kg2, &g2, "multiply", kg2.clone()),
        (&d2, &kg2, "divide", d2.clone()),
        (&kg2, &g2, "divide", d2.clone()),
        (&kg2, &kg2, "divide", kg2.clone()),
        (&kg2, &kg2, "add", d2.clone()),
        (&kg2, &kg2, "add", opt(&d2)),
        (&kg2, &kg2, "add", g2.clone()),
        (&kg2, &kg2, "add", opt(&g2)),
        (&d2, &d2, "add", kg2.clone()),
        (&d2, &d2, "add", opt(&kg2)),
    ] {
        let op = scaled(fun, 0, 1, 2, "refuse");
        assert_eq!(trap(&pair_of(lhs_ty, rhs_ty, &out_ty, op)), "type");
    }

    // Strict UnitRef decoding: reject raw strings, wrong vocabularies/casing, missing fields,
    // wrong field types, and unknown fields across active, dormant, param, rule-output, and setting sites.
    let rule_v3 = |output: &Value| {
        let body = program(&[lit(0, &kg2, "1.00")], 0);
        json!({"ruleVersion":"3","params":{},"output":output,"program":body})
    };
    let setting_req = |ty: &Value| {
        let read = program(
            &[bind(0, &kg2, json!({"kind":"read-setting","key":"rate"}))],
            0,
        );
        let setting = json!({"key":"rate","effectiveFrom":"2026-01-01","type":ty,"value":"1.25"});
        json!({"program":read,"today":"2026-06-01","settings":[setting]})
    };
    assert_eq!(eval(&rule_v3(&kg2)), json!("1.00"));
    assert_eq!(eval(&setting_req(&kg2)), json!("1.25"));
    let malformed = malformed_quantities();
    for bad_qty in &malformed {
        assert_eq!(
            trap(&pair_of(bad_qty, &kg2, &kg2, add(0, 1, 2))),
            "invalid-ir"
        );
    }
    let bad = &malformed[1];
    let mut bad_param = program(&[param(0, &kg2, 0)], 0);
    bad_param["params"] = json!([{"name":"x","ty":bad}]);
    let kg_one = lit(1, &kg2, "1.00");
    let bad_const = [lit(3, bad, "1.00")];
    for req in [
        json!({"program":pair_of(&kg2, &kg2, &opt(bad), add(0, 1, 2))}),
        json!({"program":bad_param,"input":{"x":"1.00"}}),
        untaken(std::slice::from_ref(&kg_one), 2, &kg2, &bad_const, 1),
        unmatched(&[kg_one], 2, &kg2, &bad_const, 1),
        rule_v3(bad),
        setting_req(bad),
    ] {
        assert_eq!(trap(&req), "invalid-ir");
    }

    // Static admission (scale <= 18, operand types and units, bound operands) applies on active
    // paths, untaken branches, unmatched arms, and empty fold steps.
    let one = lit(1, &d2, "1.00");
    let mut structural = vec![
        (
            untaken(
                std::slice::from_ref(&one),
                2,
                &d2,
                &[bind(3, &wide_dec(19), add(1, 1, 19))],
                3,
            ),
            "type",
        ),
        (
            untaken(
                std::slice::from_ref(&one),
                2,
                &d2,
                &[bind(3, &wide_dec(28), add(1, 1, 28))],
                3,
            ),
            "type",
        ),
        (
            untaken(
                std::slice::from_ref(&one),
                2,
                &d2,
                &[bind(3, &d2, add(1, 0, 2))],
                3,
            ),
            "type",
        ),
        (
            unmatched(
                std::slice::from_ref(&one),
                2,
                &d2,
                &[bind(3, &wide_dec(19), add(1, 1, 19))],
                3,
            ),
            "type",
        ),
        (
            unmatched(
                std::slice::from_ref(&one),
                2,
                &d2,
                &[bind(3, &d2, add(99, 1, 2))],
                3,
            ),
            "unbound",
        ),
    ];
    let units = [one, lit(2, &kg2, "1.00"), lit(3, &g2, "1.00")];
    for (lhs, rhs, ty, scale, code) in [
        (1, 1, int(), 0, "type"),
        (1, 1, boolean.clone(), 0, "type"),
        (2, 3, kg2.clone(), 2, "type"),
        (99, 1, d2.clone(), 2, "unbound"),
        (1, 99, d2.clone(), 2, "unbound"),
    ] {
        let prog = untaken(&units, 4, &d2, &[bind(5, &ty, add(lhs, rhs, scale))], 1);
        structural.push((prog, code));
    }
    let step = block(&[bind(5, &d2, add(3, 99, 2))], 5);
    let fold = program(
        &[
            bind(0, &list_of(2, &d2), json!({"kind":"list","items":[]})),
            lit(1, &d2, "0.00"),
            bind(2, &d2, fold_op(0, 1, 3, 4, step)),
        ],
        2,
    );
    structural.push((fold, "unbound"));
    for (lhs, rhs, code) in [
        (0, 1, "type"),
        (1, 0, "type"),
        (99, 0, "unbound"),
        (0, 99, "unbound"),
    ] {
        let truth = constant(1, &boolean, "bool", json!(true));
        let prog = binary(lit(0, &d2, "1.00"), truth, &d2, add(lhs, rhs, 2));
        structural.push((prog, code));
    }
    for (prog, code) in structural {
        assert_eq!(trap(&prog), code);
    }
}
