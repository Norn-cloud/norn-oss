mod finite;
use norn_ref::execute;
use serde_json::{Value, json};

fn treasury() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/authoring_v2/treasury/compiled.json"
    ))
    .unwrap()
}

fn step(action: &str, ids: Value, input: Value) -> Value {
    json!({"call":{"actionId":action,"actor":"checker","input":{"ids":ids,"input":input}}})
}

#[test]
fn compiled_cash_shift_binds_links_pins_consumes_and_produces_atomically() {
    let ids = json!({"shift":"s","count":"c"});
    let reconcile = step(
        "treasury.reconcile_count",
        ids.clone(),
        json!({"counted":"100.01"}),
    );
    let mut twice = reconcile.clone();
    twice["expectRefusal"] = json!("already-consumed");
    let mut high = step(
        "treasury.reconcile_count",
        ids.clone(),
        json!({"counted":"150.01"}),
    );
    high["expectRefusal"] = json!("treasury.variance_out_of_band");
    let mut wrong = reconcile.clone();
    wrong["call"]["input"]["ids"]["drawer"] = json!("different");
    wrong["expectRefusal"] = json!("binding");
    let open = step("treasury.begin_count", json!({"shift":"s"}), json!({}));
    let mut req = json!({"pack":treasury(),"rows":{
        "treasury.CashShift":{"s":{"values":{"status":"open","opened_on":"2024-01-01"},
                                   "links":{"drawer":"d"}}},
        "treasury.CashDrawer":{"d":{"values":{"expected_balance":"100.00","currency":"USD"}}}
    },"offsets":{"treasury.drawer_cash":{"minor_unit":"-100.00"}},
        "steps":[open,wrong,high,reconcile,twice]});
    let result = execute("replay-trace", &req).unwrap();
    assert_eq!(result["receipts"].as_array().unwrap().len(), 2);
    assert_eq!(result["rows"]["treasury.CashShift"]["s"]["consumed"], true);
    assert_eq!(
        result["rows"]["treasury.CashDrawer"]["d"]["consumed"],
        false
    );
    assert_eq!(
        result["rows"]["treasury.CashCount"]["c"]["values"]["band"],
        "minor"
    );
    req["receipts"] = result["receipts"].clone();
    // Receipt head from the historical dual-body treasury fixture at b28099c633.
    req["head"] = json!("9d35d56fc05b52b16f09317e25f80fdb2ce0a731629052ad3cd614aac00456d2");
    assert_eq!(execute("replay-trace", &req).unwrap(), result);
    finite::check_property(0..64, |index| {
        let mut mutated = req.clone();
        let digest = req["receipts"][0]["hash"].as_str().unwrap();
        let mut bytes = digest.as_bytes().to_vec();
        let digit = u8::from_str_radix(&digest[index..=index], 16).unwrap() ^ 1;
        bytes[index] = b"0123456789abcdef"[usize::from(digit)];
        mutated["receipts"][0]["hash"] = json!(String::from_utf8(bytes).unwrap());
        assert_eq!(
            execute("replay-trace", &mutated).unwrap_err().code(),
            "receipt-mismatch"
        );
    });
}

fn decl(kind: &str, payload: &Value) -> Value {
    json!({"kind":kind,"payload":payload})
}

#[test]
fn transfer_conserves_each_book_and_overdraft_rolls_back_both_legs() {
    finite::check_property(21..=35, |excess| {
        let ty = json!({"kind":"decimal","scale":2,"lo":"-1000","hi":"1000"});
        let obj = json!({"name":"Till","properties":{"cash":{"type":ty}}});
        let rule = json!({"params":[{"name":"amount","ty":ty}],
        "body":{"lets":[{"id":0,"ty":ty,"op":{"kind":"param","param":0}}],"result":0}});
        let action = json!({"access":"office","contract":{"actionVersion":"2","actionId":"move",
        "bindings":[{"name":"a","mode":"pin","objectType":"Till"},
                    {"name":"b","mode":"pin","objectType":"Till"}]},"inputSchema":{"amount":ty},
        "transfers":[{"ledger":"cash","property":"cash","from":"a","to":"b","amount":rule}]});
        let mut action = action;
        let leg = |alias, op| {
            json!({"binding":alias,"objectType":"Till","property":"cash",
        "rule":{"params":[{"name":"amount","ty":ty}],"body":{"lets":[
            {"id":0,"ty":ty,"op":{"kind":"read","path":{"alias":alias,"property":"cash"}}},
            {"id":1,"ty":ty,"op":{"kind":"param","param":0}},
            {"id":2,"ty":ty,"op":{"kind":"bin","fun":op,"lhs":0,"rhs":1}}
        ],"result":2}}})
        };
        action["writes"] = json!([leg("a", "sub"), leg("b", "add")]);
        let ledger = json!({"id":"cash","objectType":"Till","property":"cash","unit":"USD",
                        "negative":false});
        let pack = json!({"definitions":[decl("ledger",&ledger),decl("object",&obj),
        decl("access",&json!({"policyId":"office"})),decl("action",&action)]});
        let call = |n| step("move", json!({"a":"1","b":"2"}), json!({"amount":n}));
        let overdraft = format!("{excess}.00");
        let mut refused = call(overdraft.as_str());
        refused["expectRefusal"] = json!("negative-balance");
        let mut req = json!({"pack":pack,"rows":{"Till":{"1":{"values":{"cash":"20.00"}},
        "2":{"values":{"cash":"0.00"}}}},"offsets":{"cash":{"USD":"-20"}},
        "steps":[refused,call("20.00")]});
        let out = execute("replay-trace", &req).unwrap();
        assert_eq!(out["rows"]["Till"]["1"]["values"]["cash"], "0.00");
        assert_eq!(out["rows"]["Till"]["2"]["values"]["cash"], "20.00");
        let mut mutant = req.clone();
        mutant["steps"] = json!([call("2.00")]);
        mutant["pack"]["definitions"][3]["payload"]["writes"][1]["rule"]["body"]["lets"][2]["op"]
            ["fun"] = json!("sub");
        assert_eq!(
            execute("replay-trace", &mutant).unwrap_err().code(),
            "transfer-mismatch"
        );
        req["offsets"]["cash"]["USD"] = json!("-19.99");
        assert_eq!(
            execute("replay-trace", &req).unwrap_err().code(),
            "unbalanced"
        );
    });
}
