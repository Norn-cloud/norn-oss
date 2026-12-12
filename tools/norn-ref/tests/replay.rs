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
    let digest = req["receipts"][0]["hash"].as_str().unwrap();
    let mut bytes = digest.as_bytes().to_vec();
    // Toggle one digest bit, keeping the hexadecimal encoding valid.
    let digit = u8::from_str_radix(&digest[..1], 16).unwrap() ^ 1;
    bytes[0] = b"0123456789abcdef"[usize::from(digit)];
    req["receipts"][0]["hash"] = json!(String::from_utf8(bytes).unwrap());
    assert_eq!(
        execute("replay-trace", &req).unwrap_err().code(),
        "receipt-mismatch"
    );
}

fn scalar(n: &str) -> Value {
    json!({"kind":n})
}

fn decl(kind: &str, payload: &Value) -> Value {
    json!({"kind":kind,"payload":payload})
}

fn input_write(name: &str, ty: &Value) -> Value {
    let params = json!([{"name":name,"ty":ty}]);
    json!({"binding":"slot","objectType":"Slot","property":name,"rule":{
        "ruleVersion":"3","params":{(name):ty},"ruleId":format!("slot.set.{name}"),"output":ty,"program":{
            "params":params,"body":{"lets":[{"id":0,"ty":ty,"op":{"kind":"param","param":0}}],
                                   "result":0}}}})
}

fn schedule() -> Value {
    let date = scalar("date");
    let text = json!({"kind":"text","maxBytes":16});
    let object = json!({"name":"Slot","properties":{"start":{"type":date},"end":{"type":date},
        "room":{"type":text},"ticket":{"type":text},"maker":{"type":text}},"unique":[["ticket"]]});
    let action = json!({"contract":{"actionVersion":"2","actionId":"book","bindings":[
        {"name":"slot","objectType":"Slot","mode":"produce"}]},"access":"office",
        "inputSchema":{"start":date,"end":date,"room":text,"ticket":text,"maker":text},
        "writes":[input_write("start",&date),input_write("end",&date),input_write("room",&text),
                  input_write("ticket",&text),input_write("maker",&text)]});
    let check = json!({"contract":{"actionVersion":"2","actionId":"release","bindings":[
        {"name":"slot","objectType":"Slot","mode":"consume"}]},"access":"office"});
    let policy = json!({"policyId":"office","abac":{"makerChecker":[{"action":"release",
        "binding":"slot","objectType":"Slot","requesterField":"maker"}]}});
    let interval = json!({"objectType":"Slot","start":"start","end":"end","partitionBy":["room"],
                         "type":date});
    json!({"definitions":[decl("object",&object),decl("action",&action),decl("access",&policy),
                          decl("no-overlap",&interval),decl("action",&check)]})
}

#[test]
fn half_open_boundaries_unique_keys_and_separation_of_duties() {
    let book = |id, room, ticket, from, to| {
        step(
            "book",
            json!({"slot":id}),
            json!({"start":from,"end":to,"room":room,"ticket":ticket,"maker":"clerk"}),
        )
    };
    let first = book("a", "east", "t1", "2024-02-01", "2024-02-10");
    let adjacent = book("b", "east", "t2", "2024-02-10", "2024-02-12");
    let parallel = book("c", "west", "t3", "2024-02-01", "2024-02-10");
    let mut overlap = book("d", "east", "t4", "2024-02-09", "2024-02-11");
    overlap["expectRefusal"] = json!("no-overlap");
    let mut duplicate = book("d", "west", "t1", "2024-03-01", "2024-03-10");
    duplicate["expectRefusal"] = json!("unique");
    let release = step("release", json!({"slot":"a"}), json!({}));
    let mut own = release.clone();
    own["call"]["actor"] = json!("clerk");
    own["expectRefusal"] = json!("maker-checker");
    let req = json!({"pack":schedule(),"steps":[first,adjacent,parallel,overlap,duplicate,own,
                                               release]});
    let out = execute("replay-trace", &req).unwrap();
    assert_eq!(out["receipts"].as_array().unwrap().len(), 4);
    assert_eq!(out["refusals"].as_array().unwrap().len(), 3);
    assert!(out["rows"]["Slot"].get("d").is_none());
}

#[test]
fn transfer_conserves_each_book_and_overdraft_rolls_back_both_legs() {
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
    let mut refused = call("20.01");
    refused["expectRefusal"] = json!("negative-balance");
    let mut req = json!({"pack":pack,"rows":{"Till":{"1":{"values":{"cash":"20.00"}},
        "2":{"values":{"cash":"0.00"}}}},"offsets":{"cash":{"USD":"-20"}},
        "steps":[refused,call("20.00")]});
    let out = execute("replay-trace", &req).unwrap();
    assert_eq!(out["rows"]["Till"]["1"]["values"]["cash"], "0.00");
    assert_eq!(out["rows"]["Till"]["2"]["values"]["cash"], "20.00");
    let mut mutant = req.clone();
    mutant["steps"] = json!([call("2.00")]);
    mutant["pack"]["definitions"][3]["payload"]["writes"][1]["rule"]["body"]["lets"][2]["op"]["fun"] =
        json!("sub");
    assert_eq!(
        execute("replay-trace", &mutant).unwrap_err().code(),
        "transfer-mismatch"
    );
    req["offsets"]["cash"]["USD"] = json!("-19.99");
    assert_eq!(
        execute("replay-trace", &req).unwrap_err().code(),
        "unbalanced"
    );
}

#[test]
fn empty_state_and_first_receipt_match_sha256_vectors() {
    let action = json!({"access":"office","contract":{"actionVersion":"2","actionId":"tick"}});
    let pack = json!({"definitions":[decl("action",&action),decl("access",&json!({
        "policyId":"office"}))]});
    let request = json!({"pack":pack,"steps":[step("tick",json!({}),json!({}))]});
    let out = execute("replay-trace", &request).unwrap();
    let state = "f6e7c1fad98728bcc9a7ef1163772f9647df532ea3ecc11422383351819c279e";
    let genesis = "05e47b9628c7ffba41b4d3a56574250e327b114074193e39130b52ba75adf028";
    let head = "0a351dac4e3762906f2258581aa78c14ca786c80a8937fa9ba2ed5dbc8e04f87";
    assert_eq!(out["postState"], state);
    assert_eq!(out["receipts"][0]["body"]["previous"], genesis);
    assert_eq!(out["head"], head);
}

#[test]
fn missing_required_property_on_produced_row_is_refused() {
    let text = json!({"kind": "text", "maxBytes": 16});
    let obj = json!({"name": "Item", "properties": {"code": {"type": text}}});
    let action = json!({
        "access": "office",
        "contract": {
            "actionVersion": "2",
            "actionId": "make",
            "bindings": [{"name": "item", "objectType": "Item", "mode": "produce"}]
        },
        "commands": [],
        "timers": null
    });
    let pack = json!({"definitions": [
        decl("object", &obj),
        decl("action", &action),
        decl("access", &json!({"policyId": "office"}))
    ]});
    let mut call = step("make", json!({"item": "i1"}), json!({}));
    call["expectRefusal"] = json!("missing-property");
    let out = execute("replay-trace", &json!({"pack": pack, "steps": [call]})).unwrap();
    assert_eq!(out["refusals"][0]["code"], "missing-property");
}
