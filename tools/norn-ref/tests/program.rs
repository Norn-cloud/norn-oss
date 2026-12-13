mod support;

use norn_ref::execute;
use serde_json::{Value, json};
use support::{bind, constant, dec, int, program};

fn eval(req: &Value) -> Value {
    execute("eval-program", req).expect("reference value")["value"].clone()
}

#[test]
fn exact_integer_wire_has_one_encoding_per_value() {
    let run = |value| {
        execute(
            "eval-program",
            &program(&[constant(0, &int(), "int", value)], 0),
        )
    };
    for raw in [
        json!(9007199254740991_i64),
        json!("-9007199254740992"),
        json!(i64::MIN.to_string()),
        json!(i64::MAX.to_string()),
    ] {
        assert_eq!(run(raw.clone()).unwrap()["value"], raw);
    }
    for raw in [
        json!("1"),
        json!(9007199254740992_i64),
        json!("-09007199254740992"),
        json!("9223372036854775808"),
    ] {
        assert_eq!(run(raw).unwrap_err().code(), "invalid-ir");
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
        let list = json!({"kind":"list","maxLen":max,"elem":row});
        let rows = vec![json!({"qty":7}); count];
        let constructed = program(
            &[
                constant(0, &int(), "int", json!(7)),
                bind(1, &row, json!({"kind":"record","fields":{"qty":0}})),
                bind(2, &list, json!({"kind":"list","items":vec![1;count]})),
            ],
            2,
        );
        let mut read = program(&[bind(0, &list, json!({"kind":"param","param":0}))], 0);
        read["params"] = json!([{"name":"rows","ty":list}]);
        for req in [
            json!({"program":constructed,"input":{}}),
            json!({"program":read,"input":{"rows":rows}}),
        ] {
            let got = execute("eval-program", &req);
            if accepted {
                assert_eq!(got.unwrap()["value"], json!(rows));
            } else {
                assert_eq!(got.unwrap_err().code(), "list-too-long");
            }
        }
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
        let ty = json!({"kind":"text","maxBytes":max});
        let text = "é".repeat(repeats);
        let p = program(&[constant(0, &ty, "text", json!(text))], 0);
        let got = execute("eval-program", &json!({"program":p,"input":{}}));
        if accepted {
            assert_eq!(got.unwrap()["value"], text);
        } else {
            assert_eq!(got.unwrap_err().code(), "text-too-long");
        }
    }
}

#[test]
fn scoped_fold_unwrap_field_and_fuel() {
    let optional = json!({"kind":"option","inner":int()});
    let record = json!({"kind":"record","members":{"qty":optional}});
    let list = json!({"kind":"list","maxLen":4,"elem":record});
    let step = json!({"lets":[
        bind(4,&optional,json!({"kind":"field","record":3,"field":"qty"})),
        bind(5,&int(),json!({"kind":"unwrap","value":4})),
        bind(6,&int(),json!({"kind":"bin","fun":"add","lhs":2,"rhs":5}))
    ],"result":6});
    let mut p = program(
        &[
            bind(0, &list, json!({"kind":"param","param":0})),
            constant(1, &int(), "int", json!(0)),
            bind(
                7,
                &int(),
                json!({"kind":"fold","list":0,"init":1,"acc":2,"elem":3,"step":step}),
            ),
        ],
        7,
    );
    p["params"] = json!([{"name":"lines","ty":list}]);
    let mut req = json!({"program":p,"input":{"lines":[{"qty":2},{"qty":7}]},"fuel":11});
    assert_eq!(
        execute("eval-program", &req).unwrap(),
        json!({"value":9,"fuelUsed":11})
    );
    req["fuel"] = json!(10);
    assert_eq!(
        execute("eval-program", &req).unwrap_err().code(),
        "out-of-fuel"
    );
    req["input"]["lines"][0]["qty"] = Value::Null;
    assert_eq!(
        execute("eval-program", &req).unwrap_err().code(),
        "unwrap-none"
    );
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
    assert_eq!(
        execute("eval-program", &req).unwrap_err().code(),
        "setting-missing"
    );
    req["program"]["body"]["lets"][0]["ty"] = json!({"kind":"option","inner":int()});
    assert_eq!(eval(&req), Value::Null);
    req["settings"][0]["effectiveTo"] = json!("2024-02-02");
    assert_eq!(
        execute("eval-program", &req).unwrap_err().code(),
        "setting-overlap"
    );
}

#[test]
fn only_the_selected_branch_runs_and_calendar_clamp_respects_leap_years() {
    let date = json!({"kind":"date"});
    let boolean = json!({"kind":"bool"});
    let target = |mode: &str| {
        json!({"lets":[bind(3,&date,json!({
        "kind":"date-add-months","date":0,"months":1,"mode":mode
    }))],"result":3})
    };
    let p = program(
        &[
            constant(0, &date, "date", json!("2024-01-31")),
            constant(1, &int(), "int", json!(1)),
            bind(
                2,
                &boolean,
                json!({"kind":"exists","path":{"alias":"r","property":"x"}}),
            ),
            bind(
                4,
                &date,
                json!({"kind":"if","cond":2,"then":target("clamp"),
                            "otherwise":target("reject")}),
            ),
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
    assert_eq!(
        execute("eval-program", &json!({"program":p}))
            .unwrap_err()
            .code(),
        "date-overflow"
    );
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
        assert_eq!(eval(&json!({"program":p})), expected);
    }
    let p = program(
        &[
            constant(0, &int(), "int", json!(i64::MIN.to_string())),
            bind(1, &int(), json!({"kind":"un","fun":"abs","arg":0})),
        ],
        1,
    );
    assert_eq!(execute("eval-program", &p).unwrap_err().code(), "overflow");
}

#[test]
fn collect_checks_optional_patterns_guards_and_order() {
    let boolean = json!({"kind":"bool"});
    let opt = json!({"kind":"option","inner":int()});
    let list = json!({"kind":"list","elem":int(),"maxLen":3});
    let arm = |pat: Value, n| {
        json!({"pats":[pat],
        "body":{"lets":[constant(4,&int(),"int",json!(n))],"result":4}})
    };
    let mut never = arm(json!({"kind":"wild"}), 7);
    never["guard"] = json!({"lets":[constant(3,&boolean,"bool",json!(false))],"result":3});
    let mut p = program(
        &[
            bind(
                0,
                &opt,
                json!({"kind":"read","path":{"alias":"r","hops":["lot"],"property":"n"}}),
            ),
            bind(1, &list, json!({"kind":"match","table":0,"scrutinees":[0]})),
        ],
        1,
    );
    p["tables"] = json!([{"columns":[opt],"hitPolicy":"collect","arms":[
        arm(json!({"kind":"none"}),0),never,
        arm(json!({"kind":"some","inner":{"kind":"int-range","lo":1,"hi":2}}),1),
        arm(json!({"kind":"wild"}),2)
    ]}]);
    assert_eq!(eval(&json!({"program":p})), json!([0, 2]));
    assert_eq!(
        eval(&json!({"program":p,"reads":{"r":{"lot":{"n":2}}}})),
        json!([1, 2])
    );
}
