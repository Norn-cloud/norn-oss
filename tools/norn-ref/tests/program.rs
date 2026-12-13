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

#[test]
fn typed_text_ops_enforce_unicode_scalars_limits_types_and_costs() {
    let text = |max: usize| json!({"kind":"text","maxBytes":max});
    let boolean = json!({"kind":"bool"});
    let currency = json!({"kind":"currency"});
    let wide = text(128);
    let small = text(64);

    // UnOp::Trim: ASCII and Unicode whitespace, cost accounting, and narrow output bound.
    let mut trim_prog = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &wide, json!({"kind":"un","fun":"trim","arg":0})),
        ],
        1,
    );
    trim_prog["params"] = json!([{"name":"s","ty":wide}]);
    for (input, expected) in [
        ("  hello  ", "hello"),
        ("\t\r\n\u{00a0}hi there\u{2003}\n", "hi there"),
        ("   \u{00a0}\t ", ""),
        ("", ""),
    ] {
        let req = json!({"program":trim_prog,"input":{"s":input},"fuel":5});
        assert_eq!(
            execute("eval-program", &req).unwrap(),
            json!({"value":expected,"fuelUsed":5})
        );
    }
    assert_eq!(
        execute(
            "eval-program",
            &json!({"program":trim_prog,"input":{"s":" hi "},"fuel":4})
        )
        .unwrap_err()
        .code(),
        "out-of-fuel"
    );
    let mut narrow_trim = trim_prog.clone();
    narrow_trim["body"]["lets"][1]["ty"] = text(3);
    assert_eq!(
        execute(
            "eval-program",
            &json!({"program":narrow_trim,"input":{"s":"  abcd  "}})
        )
        .unwrap_err()
        .code(),
        "text-too-long"
    );

    // Op::StartsWith: exact UTF-8 prefix matching and weighted fuel cost.
    let mut sw_prog = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &small, json!({"kind":"param","param":1})),
            bind(
                2,
                &boolean,
                json!({"kind":"starts-with","text":0,"prefix":1}),
            ),
        ],
        2,
    );
    sw_prog["params"] = json!([{"name":"s","ty":wide},{"name":"p","ty":small}]);
    for (s, p, expected) in [
        ("Hello, World!", "Hello", true),
        ("Hello, World!", "World", false),
        ("Hello", "", true),
        ("", "", true),
        ("hi", "high", false),
        ("élan", "é", true),
        ("élan", "e", false),
    ] {
        let req = json!({"program":sw_prog,"input":{"s":s,"p":p},"fuel":8});
        assert_eq!(
            execute("eval-program", &req).unwrap(),
            json!({"value":expected,"fuelUsed":8})
        );
    }
    assert_eq!(
        execute(
            "eval-program",
            &json!({"program":sw_prog,"input":{"s":"abc","p":"a"},"fuel":7})
        )
        .unwrap_err()
        .code(),
        "out-of-fuel"
    );

    // Op::Take: Unicode scalar prefix, static <= 16384 admission even in untaken branch,
    // and narrowed text bound propagation into downstream trim cost.
    let run_take = |s: &str, count: u32, out_max: usize| {
        let mut p = program(
            &[
                bind(0, &wide, json!({"kind":"param","param":0})),
                bind(
                    1,
                    &text(out_max),
                    json!({"kind":"take","text":0,"count":count}),
                ),
            ],
            1,
        );
        p["params"] = json!([{"name":"s","ty":wide}]);
        execute("eval-program", &json!({"program":p,"input":{"s":s}}))
    };
    for (s, count, expected) in [
        ("a😀éz", 0, ""),
        ("a😀éz", 2, "a😀"),
        ("a😀éz", 10, "a😀éz"),
        ("e\u{0301}x", 1, "e"),
        ("e\u{0301}x", 2, "e\u{0301}"),
        ("ok", 16_384, "ok"),
    ] {
        assert_eq!(run_take(s, count, 128).unwrap()["value"], json!(expected));
    }
    assert_eq!(run_take("😀😀", 2, 4).unwrap_err().code(), "text-too-long");
    assert_eq!(run_take("x", 16_385, 128).unwrap_err().code(), "type");

    // Static admission rejects count > 16384 even inside an untaken branch.
    let untaken_bad_take = program(
        &[
            constant(0, &boolean, "bool", json!(false)),
            constant(1, &wide, "text", json!("ok")),
            bind(
                2,
                &wide,
                json!({
                    "kind":"if",
                    "cond":0,
                    "then":{"lets":[bind(3,&wide,json!({"kind":"take","text":1,"count":16_385}))],"result":3},
                    "otherwise":{"lets":[],"result":1}
                }),
            ),
        ],
        2,
    );
    assert_eq!(
        execute("eval-program", &json!({"program":untaken_bad_take}))
            .unwrap_err()
            .code(),
        "type"
    );
    for bad_count in [json!(-1), json!("5"), json!(1.5)] {
        let malformed = program(
            &[
                constant(0, &wide, "text", json!("ok")),
                bind(1, &wide, json!({"kind":"take","text":0,"count":bad_count})),
            ],
            1,
        );
        assert_eq!(
            execute("eval-program", &json!({"program":malformed}))
                .unwrap_err()
                .code(),
            "invalid-ir"
        );
    }

    // Chained take -> trim uses take's narrowed bound min(1024, 4*4) = 16 bytes (weight 1).
    let wide_1k = text(1024);
    let mut chained = program(
        &[
            bind(0, &wide_1k, json!({"kind":"param","param":0})),
            bind(1, &wide_1k, json!({"kind":"take","text":0,"count":4})),
            bind(2, &wide_1k, json!({"kind":"un","fun":"trim","arg":1})),
        ],
        2,
    );
    chained["params"] = json!([{"name":"s","ty":wide_1k}]);
    assert_eq!(
        execute(
            "eval-program",
            &json!({"program":chained,"input":{"s":" abcd"},"fuel":5})
        )
        .unwrap(),
        json!({"value":"abc","fuelUsed":5})
    );
    assert_eq!(
        execute(
            "eval-program",
            &json!({"program":chained,"input":{"s":" abcd"},"fuel":4})
        )
        .unwrap_err()
        .code(),
        "out-of-fuel"
    );

    // Non-Text operands (including Currency) trap type across trim, starts-with, and take.
    for (op, out_ty) in [
        (json!({"kind":"un","fun":"trim","arg":0}), wide.clone()),
        (
            json!({"kind":"starts-with","text":0,"prefix":0}),
            boolean.clone(),
        ),
        (json!({"kind":"take","text":0,"count":2}), wide.clone()),
    ] {
        let mut bad_currency = program(
            &[
                bind(0, &currency, json!({"kind":"param","param":0})),
                bind(1, &out_ty, op),
            ],
            1,
        );
        bad_currency["params"] = json!([{"name":"c","ty":currency}]);
        assert_eq!(
            execute(
                "eval-program",
                &json!({"program":bad_currency,"input":{"c":"USD"}})
            )
            .unwrap_err()
            .code(),
            "type"
        );
    }
}

#[test]
fn typed_temporal_ops_and_pinned_2025b_dst_resolution() {
    let date = json!({"kind":"date"});
    let instant = json!({"kind":"instant"});
    let boolean = json!({"kind":"bool"});
    let text64 = json!({"kind":"text","maxBytes":64});
    let text16 = json!({"kind":"text","maxBytes":16});

    // DaysBetween: signed to - from across Gregorian leap boundaries and full 0001..9999 span.
    let mut days_between = program(
        &[
            bind(0, &date, json!({"kind":"param","param":0})),
            bind(1, &date, json!({"kind":"param","param":1})),
            bind(2, &int(), json!({"kind":"days-between","from":0,"to":1})),
        ],
        2,
    );
    days_between["params"] = json!([{"name":"from","ty":date},{"name":"to","ty":date}]);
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
    let mut add_days = program(
        &[
            bind(0, &date, json!({"kind":"param","param":0})),
            bind(1, &int(), json!({"kind":"param","param":1})),
            bind(2, &date, json!({"kind":"add-days","date":0,"days":1})),
        ],
        2,
    );
    add_days["params"] = json!([{"name":"d","ty":date},{"name":"n","ty":int()}]);
    for (d, n, expected) in [
        ("2000-02-28", json!(1), Ok("2000-02-29")),
        ("1900-02-28", json!(1), Ok("1900-03-01")),
        ("2100-03-01", json!(-1), Ok("2100-02-28")),
        ("0001-01-01", json!(3_652_058), Ok("9999-12-31")),
        ("9999-12-31", json!(-3_652_058), Ok("0001-01-01")),
        ("0001-01-01", json!(-1), Err("date-overflow")),
        ("9999-12-31", json!(1), Err("date-overflow")),
        (
            "2025-01-01",
            json!(i64::MAX.to_string()),
            Err("date-overflow"),
        ),
        (
            "2025-01-01",
            json!(i64::MIN.to_string()),
            Err("date-overflow"),
        ),
    ] {
        let req = json!({"program":add_days,"input":{"d":d,"n":n}});
        let got = execute("eval-program", &req);
        match expected {
            Ok(want) => assert_eq!(got.unwrap()["value"], json!(want)),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }

    // AddSeconds: exact nanosecond preservation and UTC 0001..=9999 bounds.
    let mut add_secs = program(
        &[
            bind(0, &instant, json!({"kind":"param","param":0})),
            bind(1, &int(), json!({"kind":"param","param":1})),
            bind(
                2,
                &instant,
                json!({"kind":"add-seconds","instant":0,"seconds":1}),
            ),
        ],
        2,
    );
    add_secs["params"] = json!([{"name":"t","ty":instant},{"name":"s","ty":int()}]);
    for (t, s, expected) in [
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
        (
            "2025-01-01T00:00:00Z",
            json!(i64::MAX.to_string()),
            Err("date-overflow"),
        ),
        (
            "2025-01-01T00:00:00Z",
            json!(i64::MIN.to_string()),
            Err("date-overflow"),
        ),
    ] {
        let req = json!({"program":add_secs,"input":{"t":t,"s":s}});
        let got = execute("eval-program", &req);
        match expected {
            Ok(want) => assert_eq!(got.unwrap()["value"], json!(want)),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }

    // ResolveLocalTimestamp: pinned 2025b DST gaps/folds, future POSIX rules,
    // invalid inputs, UTC 0001..=9999 shift bounds, and exact fuel weight.
    let dst_enum = json!({"kind":"enum","values":["reject","earlier","later"]});
    let mut resolve = program(
        &[
            bind(0, &text64, json!({"kind":"param","param":0})),
            bind(1, &text64, json!({"kind":"param","param":1})),
            bind(2, &dst_enum, json!({"kind":"param","param":2})),
            bind(
                3,
                &instant,
                json!({"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}),
            ),
        ],
        3,
    );
    resolve["params"] = json!([
        {"name":"local","ty":text64},
        {"name":"zone","ty":text64},
        {"name":"policy","ty":dst_enum}
    ]);
    for (local, zone, policy, expected) in [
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
            "Africa/Cairo",
            "reject",
            Ok("1745531999500000000"),
        ),
        (
            "2025-04-25T01:00:00",
            "Africa/Cairo",
            "reject",
            Ok("1745532000000000000"),
        ),
        (
            "2025-04-25T00:00:00",
            "Africa/Cairo",
            "reject",
            Err("nonexistent-local-time"),
        ),
        (
            "2025-04-25T00:59:59.999999999",
            "Africa/Cairo",
            "earlier",
            Err("nonexistent-local-time"),
        ),
        (
            "2025-04-25T00:30:00",
            "Africa/Cairo",
            "later",
            Err("nonexistent-local-time"),
        ),
        // New York spring gap always refused across all policies.
        (
            "2025-03-09T02:30:00",
            "America/New_York",
            "reject",
            Err("nonexistent-local-time"),
        ),
        (
            "2025-03-09T02:30:00",
            "America/New_York",
            "earlier",
            Err("nonexistent-local-time"),
        ),
        (
            "2025-03-09T02:30:00",
            "America/New_York",
            "later",
            Err("nonexistent-local-time"),
        ),
        // New York fall-back fold (60 min) and Lord Howe fold (30 min).
        (
            "2025-11-02T01:30:00",
            "America/New_York",
            "reject",
            Err("ambiguous-local-time"),
        ),
        (
            "2025-11-02T01:30:00",
            "America/New_York",
            "earlier",
            Ok("1762061400000000000"),
        ),
        (
            "2025-11-02T01:30:00",
            "America/New_York",
            "later",
            Ok("1762065000000000000"),
        ),
        (
            "2025-04-06T01:45:00",
            "Australia/Lord_Howe",
            "reject",
            Err("ambiguous-local-time"),
        ),
        (
            "2025-04-06T01:45:00",
            "Australia/Lord_Howe",
            "earlier",
            Ok("1743864300000000000"),
        ),
        (
            "2025-04-06T01:45:00",
            "Australia/Lord_Howe",
            "later",
            Ok("1743866100000000000"),
        ),
        (
            "2025-10-05T02:15:00",
            "Australia/Lord_Howe",
            "later",
            Err("nonexistent-local-time"),
        ),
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
        (
            "2090-03-25T23:30:00",
            "America/Godthab",
            "reject",
            Err("nonexistent-local-time"),
        ),
        (
            "2090-03-25T02:30:00",
            "Asia/Gaza",
            "reject",
            Err("nonexistent-local-time"),
        ),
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
        (
            "2025-01-15T09:00:00Z",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15T09:00:00+00:00",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15t09:00:00",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "0000-01-01T00:00:00",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-02-29T00:00:00",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15T23:59:60",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15T09:00:00.",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15T09:00:00.1234567890",
            "UTC",
            "reject",
            Err("invalid-local-timestamp"),
        ),
        (
            "2025-01-15T09:00:00",
            "Mars/Olympus",
            "reject",
            Err("invalid-timezone"),
        ),
        (
            "2025-01-15T09:00:00",
            "Factory",
            "reject",
            Err("invalid-timezone"),
        ),
        (
            "2025-01-15T09:00:00",
            "america/new_york",
            "reject",
            Err("invalid-timezone"),
        ),
        ("2025-01-15T09:00:00", "UTC", "shift", Err("out-of-range")),
        ("2025-01-15T09:00:00", "UTC", "", Err("out-of-range")),
    ] {
        let req = json!({
            "program": resolve,
            "input": {"local": local, "zone": zone, "policy": policy},
            "fuel": 25
        });
        let got = execute("eval-program", &req);
        match expected {
            Ok(want) => assert_eq!(got.unwrap(), json!({"value":want,"fuelUsed":25})),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }
    assert_eq!(
        execute(
            "eval-program",
            &json!({
                "program": resolve,
                "input": {"local":"2025-01-15T09:00:00","zone":"UTC","policy":"reject"},
                "fuel": 24
            })
        )
        .unwrap_err()
        .code(),
        "out-of-fuel"
    );

    // End-to-end composition: adding 86400 physical seconds across NY spring-forward lands at 01:00.
    let composed = program(
        &[
            constant(0, &text64, "text", json!("2025-03-09T00:00:00")),
            constant(1, &text64, "text", json!("2025-03-10T01:00:00")),
            constant(2, &text64, "text", json!("America/New_York")),
            constant(3, &text16, "text", json!("reject")),
            constant(4, &int(), "int", json!(86_400)),
            bind(
                5,
                &instant,
                json!({"kind":"resolve-local-timestamp","local":0,"zone":2,"policy":3}),
            ),
            bind(
                6,
                &instant,
                json!({"kind":"add-seconds","instant":5,"seconds":4}),
            ),
            bind(
                7,
                &instant,
                json!({"kind":"resolve-local-timestamp","local":1,"zone":2,"policy":3}),
            ),
            bind(
                8,
                &boolean,
                json!({"kind":"bin","fun":"eq","lhs":6,"rhs":7}),
            ),
        ],
        8,
    );
    assert_eq!(eval(&json!({"program":composed})), json!(true));

    // Wrong-type operands trap type across days-between, add-days, add-seconds, and resolve.
    for (op, out_ty) in [
        (json!({"kind":"days-between","from":0,"to":1}), int()),
        (json!({"kind":"add-days","date":0,"days":2}), date.clone()),
        (
            json!({"kind":"add-seconds","instant":0,"seconds":2}),
            instant.clone(),
        ),
        (
            json!({"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}),
            instant,
        ),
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
        assert_eq!(
            execute("eval-program", &json!({"program":bad}))
                .unwrap_err()
                .code(),
            "type"
        );
    }
}

#[test]
fn resolve_local_timestamp_validates_enum_dst_policies_including_dormant_branches() {
    let boolean = json!({"kind":"bool"});
    let instant = json!({"kind":"instant"});
    let text16 = json!({"kind":"text","maxBytes":16});
    let text64 = json!({"kind":"text","maxBytes":64});
    let enum_ty = |values: &[&str]| json!({"kind":"enum","values":values});
    let dst_enum = enum_ty(&["reject", "earlier", "later"]);
    let subset_enum = enum_ty(&["earlier", "later"]);
    let bad_enum = enum_ty(&["reject", "shift"]);
    let opt_dst = json!({"kind":"option","inner":dst_enum});
    let ny = "America/New_York";
    let base = "2025-01-15T09:00:00";
    let resolve_op = |l: u32, z: u32, p: u32| {
        json!({"kind":"resolve-local-timestamp","local":l,"zone":z,"policy":p})
    };

    // Valid constant text literals (even with wider maxBytes) keep policy weight 1.
    for (lit, expected) in [
        ("reject", Err("ambiguous-local-time")),
        ("earlier", Ok("1762061400000000000")),
        ("later", Ok("1762065000000000000")),
    ] {
        let prog = program(
            &[
                constant(0, &text64, "text", json!("2025-11-02T01:30:00")),
                constant(1, &text64, "text", json!(ny)),
                constant(2, &text64, "text", json!(lit)),
                bind(3, &instant, resolve_op(0, 1, 2)),
            ],
            3,
        );
        let got = execute("eval-program", &json!({"program":prog,"fuel":25}));
        match expected {
            Ok(want) => assert_eq!(got.unwrap(), json!({"value":want,"fuelUsed":25})),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }

    // Valid non-empty Enum subset literal resolves folds cleanly.
    let subset_prog = program(
        &[
            constant(0, &text64, "text", json!("2025-11-02T01:30:00")),
            constant(1, &text64, "text", json!(ny)),
            constant(2, &subset_enum, "enum", json!("later")),
            bind(3, &instant, resolve_op(0, 1, 2)),
        ],
        3,
    );
    assert_eq!(
        eval(&json!({"program":subset_prog})),
        json!("1762065000000000000")
    );

    // Dynamic Text params/reads and invalid text literals are rejected on active and dormant paths.
    let mut dynamic_text_param = program(
        &[
            constant(0, &text64, "text", json!(base)),
            constant(1, &text64, "text", json!("UTC")),
            bind(2, &text16, json!({"kind":"param","param":0})),
            bind(3, &instant, resolve_op(0, 1, 2)),
        ],
        3,
    );
    dynamic_text_param["params"] = json!([{"name":"policy","ty":text16}]);
    let req = json!({"program":dynamic_text_param,"input":{"policy":"reject"}});
    assert_eq!(execute("eval-program", &req).unwrap_err().code(), "type");

    let read_policy = json!({"kind":"read","path":{"alias":"row","property":"dst_policy"}});
    let mut bad_policy_lets: Vec<Value> = vec![bind(5, &text16, read_policy.clone())];
    for bad_lit in ["shift", "REJECT", ""] {
        bad_policy_lets.push(constant(5, &text16, "text", json!(bad_lit)));
    }
    for members in [
        &["reject", "shift"][..],
        &["open", "closed"],
        &[],
        &["REJECT"],
        &[""],
    ] {
        bad_policy_lets.push(bind(5, &enum_ty(members), read_policy.clone()));
    }
    for bad_let in bad_policy_lets {
        let active = program(
            &[
                constant(0, &text64, "text", json!(base)),
                constant(1, &text64, "text", json!("UTC")),
                bad_let.clone(),
                bind(6, &instant, resolve_op(0, 1, 5)),
            ],
            6,
        );
        let dormant = program(
            &[
                constant(0, &boolean, "bool", json!(false)),
                constant(1, &text64, "text", json!(base)),
                constant(2, &text64, "text", json!("UTC")),
                constant(3, &text16, "text", json!("reject")),
                bind(
                    4,
                    &instant,
                    json!({
                        "kind":"if",
                        "cond":0,
                        "then":{"lets":[bad_let,bind(6,&instant,resolve_op(1,2,5))],"result":6},
                        "otherwise":{"lets":[bind(7,&instant,resolve_op(1,2,3))],"result":7}
                    }),
                ),
            ],
            4,
        );
        for prog in [active, dormant] {
            let req = json!({"program":prog,"reads":{"row":{"dst_policy":"reject"}}});
            assert_eq!(execute("eval-program", &req).unwrap_err().code(), "type");
        }
    }

    // Bad persisted Enum literal, unmatched Match arm, and empty-list Fold step are rejected.
    let dormant_bad_const = program(
        &[
            constant(0, &boolean, "bool", json!(false)),
            constant(1, &text64, "text", json!(base)),
            constant(2, &text64, "text", json!("UTC")),
            constant(3, &text16, "text", json!("reject")),
            bind(
                4,
                &instant,
                json!({
                    "kind":"if",
                    "cond":0,
                    "then":{
                        "lets":[
                            constant(5, &dst_enum, "enum", json!("shift")),
                            bind(6, &instant, resolve_op(1, 2, 5))
                        ],
                        "result":6
                    },
                    "otherwise":{"lets":[bind(7,&instant,resolve_op(1,2,3))],"result":7}
                }),
            ),
        ],
        4,
    );
    let mut dormant_match = program(
        &[
            constant(0, &boolean, "bool", json!(true)),
            constant(1, &text64, "text", json!(base)),
            constant(2, &text64, "text", json!("UTC")),
            constant(3, &text16, "text", json!("reject")),
            constant(4, &bad_enum, "enum", json!("reject")),
            bind(
                5,
                &instant,
                json!({"kind":"match","table":0,"scrutinees":[0]}),
            ),
        ],
        5,
    );
    dormant_match["tables"] = json!([{
        "hitPolicy":"first",
        "columns":[boolean],
        "arms":[
            {
                "pats":[{"kind":"bool","value":true}],
                "guard":null,
                "body":{"lets":[bind(6,&instant,resolve_op(1,2,3))],"result":6}
            },
            {
                "pats":[{"kind":"wild"}],
                "guard":null,
                "body":{"lets":[bind(7,&instant,resolve_op(1,2,4))],"result":7}
            }
        ]
    }]);
    let bad_list = json!({"kind":"list","elem":bad_enum,"maxLen":4});
    let dormant_fold = program(
        &[
            constant(0, &text64, "text", json!(base)),
            constant(1, &text64, "text", json!("UTC")),
            constant(2, &text16, "text", json!("reject")),
            bind(3, &instant, resolve_op(0, 1, 2)),
            bind(4, &bad_list, json!({"kind":"list","items":[]})),
            bind(
                5,
                &instant,
                json!({
                    "kind":"fold",
                    "list":4,
                    "init":3,
                    "acc":6,
                    "elem":7,
                    "step":{"lets":[bind(8,&instant,resolve_op(0,1,7))],"result":8}
                }),
            ),
        ],
        5,
    );
    for prog in [dormant_bad_const, dormant_match, dormant_fold] {
        assert_eq!(
            execute("eval-program", &json!({"program":prog}))
                .unwrap_err()
                .code(),
            "type"
        );
    }

    // Present persisted invalid Enum on a dormant branch fails closed without extra runtime reads.
    let read_local = json!({"kind":"read","path":{"alias":"row","property":"local_at"}});
    let dormant_read_prog = |policy_ty: &Value, resolve_branch: bool| {
        let mut then_lets = vec![
            bind(2, &text64, read_local.clone()),
            constant(3, &text64, "text", json!(ny)),
            bind(4, policy_ty, read_policy.clone()),
        ];
        if resolve_branch {
            then_lets.push(bind(5, &instant, resolve_op(2, 3, 4)));
        }
        then_lets.push(constant(6, &boolean, "bool", json!(false)));
        program(
            &[
                bind(
                    0,
                    &boolean,
                    json!({"kind":"read","path":{"alias":"row","property":"active"}}),
                ),
                bind(
                    1,
                    &boolean,
                    json!({
                        "kind":"if",
                        "cond":0,
                        "then":{"lets":then_lets,"result":6},
                        "otherwise":{"lets":[constant(7,&boolean,"bool",json!(true))],"result":7}
                    }),
                ),
            ],
            1,
        )
    };
    let dormant_req = dormant_read_prog(&dst_enum, true);
    for (reads, expected) in [
        (
            json!({"row":{"active":false,"dst_policy":"reject"}}),
            Ok(json!({"value":true,"fuelUsed":3})),
        ),
        (
            json!({"row":{"active":false}}),
            Ok(json!({"value":true,"fuelUsed":3})),
        ),
        (
            json!({"row":{"active":false,"dst_policy":"shift"}}),
            Err("out-of-range"),
        ),
    ] {
        let req = json!({"program":dormant_req,"reads":reads});
        let got = execute("eval-program", &req);
        match expected {
            Ok(want) => assert_eq!(got.unwrap(), want),
            Err(code) => assert_eq!(got.unwrap_err().code(), code),
        }
    }
    let dormant_opt = dormant_read_prog(&opt_dst, false);
    let reads_null = json!({"row":{"active":false,"dst_policy":null}});
    assert_eq!(
        eval(&json!({"program":dormant_opt,"reads":reads_null})),
        json!(true)
    );
    let reads_bad = json!({"row":{"active":false,"dst_policy":"shift"}});
    let bad_opt = json!({"program":dormant_opt,"reads":reads_bad});
    assert_eq!(
        execute("eval-program", &bad_opt).unwrap_err().code(),
        "out-of-range"
    );

    // Bad persisted Enum setting on a dormant branch is also rejected.
    let read_setting = json!({"kind":"read-setting","key":"dst","asOf":null});
    let dormant_setting = program(
        &[
            constant(0, &boolean, "bool", json!(false)),
            bind(
                1,
                &boolean,
                json!({
                    "kind":"if",
                    "cond":0,
                    "then":{
                        "lets":[
                            bind(2, &dst_enum, read_setting),
                            constant(3, &boolean, "bool", json!(false))
                        ],
                        "result":3
                    },
                    "otherwise":{"lets":[constant(4,&boolean,"bool",json!(true))],"result":4}
                }),
            ),
        ],
        1,
    );
    let bad_settings = json!([{
        "key":"dst",
        "effectiveFrom":"2025-01-01",
        "type":dst_enum,
        "value":"shift"
    }]);
    let setting_req = json!({
        "program":dormant_setting,
        "settings":bad_settings,
        "today":"2025-06-01"
    });
    assert_eq!(
        execute("eval-program", &setting_req).unwrap_err().code(),
        "out-of-range"
    );
}
