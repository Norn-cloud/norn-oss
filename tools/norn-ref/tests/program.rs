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

    // Aggregate 1 MiB canonical byte bound and later-element trap precedence
    // across Op::List, Ty::read (param), and Policy::Collect (Ty::conform).
    let text = |max: usize| json!({"kind":"text","maxBytes":max});
    let list_of = |max: usize, elem: &Value| json!({"kind":"list","maxLen":max,"elem":elem});
    let wide = text(400_000);
    let elem = text(350_000);
    let bounded = list_of(4, &elem);

    let mut constructed = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &wide, json!({"kind":"param","param":1})),
            bind(2, &bounded, json!({"kind":"list","items":[0,0,0,1]})),
        ],
        2,
    );
    constructed["params"] = json!([{"name":"a","ty":wide},{"name":"b","ty":wide}]);

    let boolean = json!({"kind":"bool"});
    let mut collected = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &wide, json!({"kind":"param","param":1})),
            constant(2, &boolean, "bool", json!(true)),
            bind(
                3,
                &bounded,
                json!({"kind":"match","table":0,"scrutinees":[2]}),
            ),
        ],
        3,
    );
    collected["params"] = json!([{"name":"a","ty":wide},{"name":"b","ty":wide}]);
    let arm = |id: u32| json!({"pats":[{"kind":"wild"}],"body":{"lets":[],"result":id}});
    collected["tables"] = json!([{"columns":[boolean],"hitPolicy":"collect","arms":[
        arm(0), arm(0), arm(0), arm(1)
    ]}]);

    let mut read_list = program(&[bind(0, &bounded, json!({"kind":"param","param":0}))], 0);
    read_list["params"] = json!([{"name":"items","ty":bounded}]);

    for (len, tail, trap) in [
        (349_521, 0, None),
        (349_521, 1, Some("list-too-long")),
        (350_000, 350_001, Some("text-too-long")),
    ] {
        let a = "x".repeat(len);
        let b = "y".repeat(tail);
        for req in [
            json!({"program":constructed,"input":{"a":a,"b":b}}),
            json!({"program":collected,"input":{"a":a,"b":b}}),
            json!({"program":read_list,"input":{"items":[a,a,a,b]}}),
        ] {
            let got = execute("eval-program", &req);
            match trap {
                Some(code) => assert_eq!(got.unwrap_err().code(), code),
                None => assert_eq!(got.unwrap()["value"].as_array().unwrap().len(), 4),
            }
        }
    }

    // Item-count overflow traps list-too-long before inspecting elements.
    let mut over_count = constructed.clone();
    over_count["body"]["lets"][2]["ty"] = list_of(3, &elem);
    let over_req = json!({
        "program": over_count,
        "input": {"a": "x".repeat(350_000), "b": "y".repeat(350_001)}
    });
    assert_eq!(
        execute("eval-program", &over_req).unwrap_err().code(),
        "list-too-long"
    );

    // Repeated overflowing operands skip redundant copies while still trapping a later bad item.
    let mut many = vec![0; 9_999];
    many.push(1);
    let cap = list_of(10_000, &elem);
    let mut repeated = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &wide, json!({"kind":"param","param":1})),
            bind(2, &cap, json!({"kind":"list","items":many})),
        ],
        2,
    );
    repeated["params"] = json!([{"name":"a","ty":wide},{"name":"b","ty":wide}]);
    for (tail, code) in [(0, "list-too-long"), (350_001, "text-too-long")] {
        let req = json!({
            "program": repeated,
            "input": {"a": "x".repeat(350_000), "b": "y".repeat(tail)}
        });
        assert_eq!(execute("eval-program", &req).unwrap_err().code(), code);
    }

    // Control-character escaping (2-byte and 6-byte) and precomposed NFC UTF-8 at exact 1 MiB.
    let full_text = text(1_048_576);
    let one = list_of(1, &full_text);
    let mut one_construct = program(
        &[
            bind(0, &full_text, json!({"kind":"param","param":0})),
            bind(1, &one, json!({"kind":"list","items":[0]})),
        ],
        1,
    );
    one_construct["params"] = json!([{"name":"s","ty":full_text}]);
    let mut one_read = program(&[bind(0, &one, json!({"kind":"param","param":0}))], 0);
    one_read["params"] = json!([{"name":"items","ty":one}]);
    let mixed = "\"\\\u{08}\u{0c}\n\r\t\u{7f}\u{00}";
    for (sample, accepted) in [
        ("\u{001f}".repeat(174_762), true),
        (format!("{}a", "\u{001f}".repeat(174_762)), false),
        ("\n".repeat(524_286), true),
        (format!("{}a", "\n".repeat(524_286)), false),
        (format!("{mixed}{}", "x".repeat(1_048_551)), true),
        (format!("{mixed}{}", "x".repeat(1_048_552)), false),
        ("é".repeat(524_286), true),
        (format!("{}a", "é".repeat(524_286)), false),
    ] {
        for req in [
            json!({"program":one_construct,"input":{"s":sample}}),
            json!({"program":one_read,"input":{"items":[sample]}}),
        ] {
            let got = execute("eval-program", &req);
            if accepted {
                assert_eq!(got.unwrap()["value"], json!([sample]));
            } else {
                assert_eq!(got.unwrap_err().code(), "list-too-long");
            }
        }
    }

    // Control-character expansion past 1 MiB still yields to a later element trap.
    let ctrl_wide = text(200_000);
    let ctrl_list = list_of(2, &text(175_000));
    let mut ctrl_prog = program(
        &[
            bind(0, &ctrl_wide, json!({"kind":"param","param":0})),
            bind(1, &ctrl_wide, json!({"kind":"param","param":1})),
            bind(2, &ctrl_list, json!({"kind":"list","items":[0,1]})),
        ],
        2,
    );
    ctrl_prog["params"] = json!([{"name":"a","ty":ctrl_wide},{"name":"b","ty":ctrl_wide}]);
    let ctrl_req = json!({
        "program": ctrl_prog,
        "input": {"a": "\u{001f}".repeat(174_763), "b": "z".repeat(175_001)}
    });
    assert_eq!(
        execute("eval-program", &ctrl_req).unwrap_err().code(),
        "text-too-long"
    );

    // Canonical record sizing uses normalized decimals ("1.00" -> 1 byte) and unquoted integers.
    let rec_ty = json!({"kind":"record","members":{"d":dec(2),"n":int(),"pad":text(600_000)}});
    let rec_list = list_of(2, &rec_ty);
    let mut rec_read = program(&[bind(0, &rec_list, json!({"kind":"param","param":0}))], 0);
    rec_read["params"] = json!([{"name":"rows","ty":rec_list}]);
    let max_i64 = i64::MAX.to_string();
    let min_i64 = i64::MIN.to_string();
    let row0 = json!({"d":"1.00","n":max_i64,"pad":"x".repeat(524_247)});
    for (d, n, accepted) in [
        ("1.00", max_i64.as_str(), true),
        ("10.00", max_i64.as_str(), false),
        ("1.00", min_i64.as_str(), false),
    ] {
        let row1 = json!({"d":d,"n":n,"pad":"x".repeat(524_246)});
        let req = json!({"program":rec_read,"input":{"rows":[row0,row1]}});
        let got = execute("eval-program", &req);
        if accepted {
            assert_eq!(got.unwrap()["value"].as_array().unwrap().len(), 2);
        } else {
            assert_eq!(got.unwrap_err().code(), "list-too-long");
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

    // Half-open Instant interval overlap: touching, overlap, disjoint, and
    // zero/reversed endpoints on either side without short-circuit bypass.
    let instant = json!({"kind":"instant"});
    let mut overlap = program(
        &[
            bind(0, &instant, json!({"kind":"param","param":0})),
            bind(1, &instant, json!({"kind":"param","param":1})),
            bind(2, &instant, json!({"kind":"param","param":2})),
            bind(3, &instant, json!({"kind":"param","param":3})),
            bind(
                4,
                &boolean,
                json!({"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3}),
            ),
        ],
        4,
    );
    overlap["params"] = json!([
        {"name":"aStart","ty":instant},
        {"name":"aEnd","ty":instant},
        {"name":"bStart","ty":instant},
        {"name":"bEnd","ty":instant}
    ]);
    for (a_start, a_end, b_start, b_end, expected) in [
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
        let req = json!({
            "program": overlap,
            "input": {"aStart": a_start, "aEnd": a_end, "bStart": b_start, "bEnd": b_end}
        });
        let got = execute("eval-program", &req);
        match expected {
            Ok(flag) => assert_eq!(got.unwrap()["value"], json!(flag)),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }

    // Non-Instant operands trap type.
    let bad_ty = program(
        &[
            constant(0, &date, "date", json!("2024-02-01")),
            constant(1, &date, "date", json!("2024-02-02")),
            bind(
                2,
                &boolean,
                json!({"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":0,"bEnd":1}),
            ),
        ],
        2,
    );
    assert_eq!(
        execute("eval-program", &json!({"program":bad_ty}))
            .unwrap_err()
            .code(),
        "type"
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
