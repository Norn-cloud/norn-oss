mod support;

mod finite;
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
    finite::check_property(
        (9007199254740980_i64..=9007199254741000)
            .flat_map(|x| [x, -x])
            .chain([i64::MIN, i64::MAX, 0, 1]),
        |n| {
            let numeric = n.unsigned_abs() < (1 << 53);
            for (raw, valid) in [
                (json!(n), numeric),
                (json!(n.to_string()), !numeric),
                (
                    json!(format!(
                        "{}0{}",
                        if n < 0 { "-" } else { "" },
                        n.unsigned_abs()
                    )),
                    false,
                ),
            ] {
                let result = run(raw.clone());
                if valid {
                    assert_eq!(result.unwrap()["value"], raw);
                } else {
                    assert_eq!(result.unwrap_err().code(), "invalid-ir");
                }
            }
        },
    );
    for n in [i128::from(i64::MAX) + 1, i128::from(i64::MIN) - 1] {
        assert_eq!(run(json!(n.to_string())).unwrap_err().code(), "invalid-ir");
    }
}

#[test]
fn collection_constructors_and_inputs_obey_the_same_item_limits() {
    let row = json!({"kind":"record","members":{"qty":int()}});
    finite::check_property(
        (0..=4)
            .flat_map(|m| (0..=5).map(move |n| (m, n)))
            .chain([(20000, 10000), (20000, 10001)]),
        |(max, count)| {
            let accepted = count <= max.min(10000);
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
        },
    );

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
    finite::check_property([1, 2, 3, 4, 2_000_000_usize], |max| {
        let limit = max.min(1_048_576) / 2;
        for repeats in limit.saturating_sub(1)..=limit + 1 {
            let accepted = repeats <= limit;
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
    });
}

#[test]
fn scoped_fold_unwrap_field_and_fuel() {
    finite::check_property(-16..=16, |qty| {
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
        let mut req = json!({"program":p,"input":{"lines":[{"qty":qty},{"qty":7}]},"fuel":11});
        assert_eq!(
            execute("eval-program", &req).unwrap(),
            json!({"value":qty+7,"fuelUsed":11})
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
    });
}

#[test]
fn effective_dates_are_half_open_and_missing_is_optional_only_when_declared() {
    finite::check_property(1..=12, |rate| {
        let settings = json!([
            {"key":"rate","type":int(),"value":"1","effectiveFrom":"2024-01-01",
             "effectiveTo":"2024-02-01"},
            {"key":"rate","type":int(),"value":rate.to_string(),"effectiveFrom":"2024-02-01T00:00:00Z"}
        ]);
        let p = program(
            &[bind(0, &int(), json!({"kind":"read-setting","key":"rate"}))],
            0,
        );
        let mut req = json!({"settings":settings,"program":p,"today":"2024-02-01"});
        assert_eq!(eval(&req), rate);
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
    });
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
    finite::check_property(-4..=6, |n| {
        let expected = if (1..=2).contains(&n) {
            json!([1, 2])
        } else {
            json!([2])
        };
        assert_eq!(
            eval(&json!({"program":p,"reads":{"r":{"lot":{"n":n}}}})),
            expected
        );
    });
}

#[test]
fn typed_text_ops_enforce_unicode_scalars_limits_types_and_costs() {
    let wide = json!({"kind":"text","maxBytes":128});

    let mut trim_prog = program(
        &[
            bind(0, &wide, json!({"kind":"param","param":0})),
            bind(1, &wide, json!({"kind":"un","fun":"trim","arg":0})),
        ],
        1,
    );
    trim_prog["params"] = json!([{"name":"s","ty":wide}]);
    finite::check_property(
        (0..=0x3000)
            .filter_map(char::from_u32)
            .filter(|c| c.is_whitespace()),
        |c| {
            let input = format!("{c}é{c}z{c}");
            let req = json!({"program":trim_prog,"input":{"s":input}});
            assert_eq!(eval(&req), input.trim());
        },
    );
}

#[test]
fn typed_temporal_ops_and_pinned_2025b_dst_resolution() {
    let date = json!({"kind":"date"});
    let mut days_between = program(
        &[
            bind(0, &date, json!({"kind":"param","param":0})),
            bind(1, &date, json!({"kind":"param","param":1})),
            bind(2, &int(), json!({"kind":"days-between","from":0,"to":1})),
        ],
        2,
    );
    days_between["params"] = json!([{"name":"from","ty":date},{"name":"to","ty":date}]);
    finite::check_property(1800..=2200, |year| {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let a = format!("{year}-02-28");
        let b = format!("{year}-03-01");
        for (from, to, sign) in [(&a, &b, 1), (&b, &a, -1)] {
            let req = json!({"program":days_between,"input":{"from":from,"to":to}});
            assert_eq!(eval(&req), sign * if leap { 2 } else { 1 });
        }
    });
}

#[test]
fn resolve_local_timestamp_validates_enum_dst_policies_including_dormant_branches() {
    let instant = json!({"kind":"instant"});
    let text64 = json!({"kind":"text","maxBytes":64});
    let ny = "America/New_York";
    let resolve_op = |l: u32, z: u32, p: u32| json!({"kind":"resolve-local-timestamp","local":l,"zone":z,"policy":p});
    finite::check_property(0_i64..60, |minute| {
        for lit in ["reject", "earlier", "later"] {
            let prog = program(
                &[
                    constant(
                        0,
                        &text64,
                        "text",
                        json!(format!("2025-11-02T01:{minute:02}:00")),
                    ),
                    constant(1, &text64, "text", json!(ny)),
                    constant(2, &text64, "text", json!(lit)),
                    bind(3, &instant, resolve_op(0, 1, 2)),
                ],
                3,
            );
            let got = execute("eval-program", &json!({"program":prog,"fuel":25}));
            if lit == "reject" {
                assert_eq!(got.unwrap_err().code(), "ambiguous-local-time");
            } else {
                let second = 1762059600 + minute * 60 + if lit == "later" { 3600 } else { 0 };
                assert_eq!(
                    got.unwrap(),
                    json!({"value":(second*1_000_000_000).to_string(),"fuelUsed":25})
                );
            }
        }
    });
}

#[test]
fn list_concat_enforces_bounds_canonical_bytes_order_and_traps() {
    let list_of = |max: usize, elem: &Value| json!({"kind":"list","maxLen":max,"elem":elem});
    let concat_prog = |left_ty: &Value, right_ty: &Value, out_ty: &Value| {
        let mut p = program(
            &[
                bind(0, left_ty, json!({"kind":"param","param":0})),
                bind(1, right_ty, json!({"kind":"param","param":1})),
                bind(2, out_ty, json!({"kind":"list-concat","lhs":0,"rhs":1})),
            ],
            2,
        );
        p["params"] = json!([{"name":"a","ty":left_ty},{"name":"b","ty":right_ty}]);
        p
    };

    finite::check_property(1..=6_usize, |limit| {
        let ty = list_of(limit, &int());
        let basic = concat_prog(&ty, &ty, &ty);
        let fuel = 5 + 2 * limit;
        for i in 0..=limit {
            for j in 0..=limit {
                let a: Vec<_> = (0..i).collect();
                let b: Vec<_> = (0..j).rev().collect();
                let mut req = json!({"program":basic,"input":{"a":a,"b":b},"fuel":fuel});
                let got = execute("eval-program", &req);
                if i + j > limit {
                    assert_eq!(got.unwrap_err().code(), "list-too-long");
                } else {
                    let want: Vec<_> = a.into_iter().chain(b).collect();
                    assert_eq!(got.unwrap(), json!({"value":want,"fuelUsed":fuel}));
                    req["fuel"] = json!(fuel - 1);
                    assert_eq!(
                        execute("eval-program", &req).unwrap_err().code(),
                        "out-of-fuel"
                    );
                }
            }
        }
    });
}

#[test]
fn scaled_binary_wire_semantics_rounding_bounds_and_traps() {
    let wide_dec = |scale: u8| {
        json!({
            "kind":"decimal",
            "scale":scale,
            "lo":"-79228162514264337593543950335",
            "hi":"79228162514264337593543950335"
        })
    };
    let frac_scale = |s: &str| {
        s.split_once('.')
            .map_or(0_u8, |(_, frac)| u8::try_from(frac.len()).unwrap())
    };
    let run_scaled = |fun: &str, lhs: &str, rhs: &str, scale: u8, rounding: &str| {
        let p = program(
            &[
                constant(0, &wide_dec(frac_scale(lhs)), "decimal", json!(lhs)),
                constant(1, &wide_dec(frac_scale(rhs)), "decimal", json!(rhs)),
                bind(
                    2,
                    &wide_dec(scale),
                    json!({
                        "kind":"scaled-binary",
                        "fun":fun,
                        "lhs":0,
                        "rhs":1,
                        "scale":scale,
                        "rounding":rounding
                    }),
                ),
            ],
            2,
        );
        execute("eval-program", &json!({"program":p}))
    };

    finite::check_property(-10..=10, |a| {
        for b in -10..=10 {
            for (op, want) in [("add", a + b), ("subtract", a - b), ("multiply", a * b)] {
                let got = run_scaled(op, &a.to_string(), &b.to_string(), 0, "refuse").unwrap();
                assert_eq!(got["value"], want.to_string());
            }
            let got = run_scaled("divide", &a.to_string(), &b.to_string(), 0, "refuse");
            if b == 0 {
                assert_eq!(got.unwrap_err().code(), "div-by-zero");
            } else if a % b != 0 {
                assert_eq!(got.unwrap_err().code(), "rounding-required");
            } else {
                assert_eq!(got.unwrap()["value"], (a / b).to_string());
            }
        }
    });
}
