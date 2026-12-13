mod finite;
use norn_ref::execute;
use serde_json::{Value, json};

fn summary() -> Value {
    let money = json!({"kind":"decimal","scale":2,"lo":"0","hi":"10000"});
    let text = json!({"kind":"text","maxBytes":16});
    let integer = json!({"kind":"int","lo":0,"hi":100});
    let boolean = json!({"kind":"bool"});
    let rule = |prop, ty: &Value| {
        json!({"ruleId":"r","ruleVersion":"3","params":{},"output":ty,"program":{
        "params":[],"body":{"lets":[{"id":0,"ty":ty,"op":{"kind":"read","path":{
            "alias":"r","property":prop}}}],"result":0}}})
    };
    let agg = |name, fun| {
        json!({"name":name,"ty":money,"value":{
        "kind":"aggregate","fun":fun,"path":{"property":"amount"}}})
    };
    let view = json!({"viewId":"regional","from":"Sale","groupBy":["region"],
        "defaultLimit":4,"maxLimit":10,"filter":rule("open",&boolean),"select":[
            {"name":"region","ty":text,"value":{"kind":"field","path":{"property":"region"}}},
            {"name":"copy","ty":text,"value":{"kind":"computed","rule":rule("region",&text)}},
            {"name":"n","ty":integer,"value":{"kind":"aggregate","fun":"count"}},
            agg("total","sum"),agg("smallest","min"),agg("largest","max")],
        "orderBy":[{"column":"total","direction":"desc"}]});
    let object = json!({"name":"Sale","properties":{"region":{"type":text},"open":{"type":boolean},
        "amount":{"type":money,"markings":["finance.cash"]}}});
    let marking = json!({"id":"finance.cash","category":"finance","severity":"moderate"});
    let pack = json!([{"payload":{"markings":[marking]}},{"payload":{"extensions":{
        "norn.v2/1.0.0":{"object":object,"views":[view]}}}}]);
    let row = |r, amount, open| json!({"values":{"region":r,"amount":amount,"open":open}});
    let mut hidden = row("north", "999.00", true);
    hidden["label"] = json!({"level":3,"bits":0,"localOnly":false});
    json!({"pack":pack,"view":"regional","markingOrder":["finance.cash"],
           "clearance":{"level":2,"bits":0,"overflow":["finance"],"localOnly":false},
           "rows":{"Sale":{"1":row("east","7.00",true),"2":row("east","4.25",true),
               "3":row("west","9.00",true),"4":row("east","90.00",false),"5":hidden}}})
}

#[test]
fn filter_then_group_then_order_then_limit_visible_rows() {
    let mut req = summary();
    let out = execute("eval-view", &req).unwrap();
    assert_eq!(
        out["rows"],
        json!([
            {"region":"east","copy":"east","n":2,"total":"11.25","smallest":"4.25","largest":"7.00"},
            {"region":"west","copy":"west","n":1,"total":"9.00","smallest":"9.00","largest":"9.00"}
        ])
    );
    finite::check_property(
        [
            ("body", json!("true"), "rule-body"),
            ("body", Value::Null, "rule-body"),
            ("params", json!({"unused":{"kind":"bool"}}), "rule-params"),
        ],
        |(field, value, code)| {
            let mut mixed = req.clone();
            let filter = &mut mixed["pack"][1]["payload"]["extensions"]["norn.v2/1.0.0"]["views"]
                [0]["filter"];
            filter[field] = value;
            assert_eq!(execute("eval-program", filter).unwrap_err().code(), code);
            assert_eq!(execute("eval-view", &mixed).unwrap_err().code(), code);
        },
    );
    req["limit"] = json!(1);
    assert_eq!(
        execute("eval-view", &req).unwrap()["rows"],
        json!([out["rows"][0]])
    );
    for n in [0, 11] {
        req["limit"] = json!(n);
        assert_eq!(execute("eval-view", &req).unwrap_err().code(), "limit");
    }
}

#[test]
fn unknown_markings_and_withheld_filter_or_aggregate_columns_fail_closed() {
    finite::check_property(1..=16, |bit| {
        let mut req = summary();
        req["clearance"]["overflow"] = json!([]);
        assert_eq!(
            execute("eval-view", &req).unwrap_err().code(),
            "unrevealable"
        );
        req["clearance"]["bits"] = json!(1);
        assert!(execute("eval-view", &req).is_ok());
        req["rows"]["Sale"]["1"]["label"] = json!({"level":0,"bits":1_u64<<bit,"localOnly":false});
        assert_eq!(
            execute("eval-view", &req).unwrap_err().code(),
            "unknown-marking"
        );
        req["rows"] = json!({});
        let obj = &mut req["pack"][1]["payload"]["extensions"]["norn.v2/1.0.0"]["object"];
        obj["properties"]["open"]["markings"] = json!(["finance.cashiers"]);
        assert_eq!(
            execute("eval-view", &req).unwrap_err().code(),
            "unknown-marking"
        );
        req["pack"][0]["payload"]["markings"]
            .as_array_mut()
            .unwrap()
            .push(json!({
        "id":"finance.cashiers","category":"finance","severity":"low"}));
        assert_eq!(
            execute("eval-view", &req).unwrap_err().code(),
            "unrevealable"
        );
    });
}

#[test]
fn residency_and_level_apply_to_every_counted_row() {
    finite::check_property(0..=2, |level| {
        let mut req = summary();
        req["rows"]["Sale"]["1"]["label"] = json!({"level":level,"bits":1,"localOnly":true});
        let out = execute("eval-view", &req).unwrap();
        assert_eq!(out["rows"][0]["region"], "west");
        req["clearance"]["localOnly"] = json!(true);
        assert_eq!(
            execute("eval-view", &req).unwrap()["rows"][0]["region"],
            "east"
        );
    });
}

#[test]
fn marked_source_object_and_bare_core_program_filter_fail_closed() {
    finite::check_property(1..=10, |limit| {
        let mut req = summary();
        req["rows"] = json!({});
        let obj = &mut req["pack"][1]["payload"]["extensions"]["norn.v2/1.0.0"]["object"];
        obj["markings"] = json!(["finance.cash"]);
        let count_only = json!({
            "viewId": "counts",
            "from": "Sale",
            "defaultLimit":limit,
            "maxLimit": 10,
            "select": [{"name": "n", "ty": {"kind": "int", "lo": 0, "hi": 100},
                        "value": {"kind": "aggregate", "fun": "count"}}]
        });
        req["pack"][1]["payload"]["extensions"]["norn.v2/1.0.0"]["views"] = json!([count_only]);
        req["view"] = json!("counts");
        req["clearance"]["overflow"] = json!([]);
        assert_eq!(
            execute("eval-view", &req).unwrap_err().code(),
            "unrevealable"
        );

        let mut bare = summary();
        bare["rows"] = json!({});
        let bare_filter = json!({
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "decimal", "scale": 2, "lo": "0", "hi": "10000"},
                     "op": {"kind": "read", "path": {"alias": "r", "property": "amount"}}},
                    {"id": 1, "ty": {"kind": "bool"},
                     "op": {"kind": "const", "value": {"kind": "bool", "value": true}}}
                ],
                "result": 1
            }
        });
        let view = &mut bare["pack"][1]["payload"]["extensions"]["norn.v2/1.0.0"]["views"][0];
        view["filter"] = bare_filter;
        view["select"] = json!([{"name": "region", "ty": {"kind": "text", "maxBytes": 16},
                             "value": {"kind": "field", "path": {"property": "region"}}}]);
        bare["clearance"]["overflow"] = json!([]);
        assert_eq!(
            execute("eval-view", &bare).unwrap_err().code(),
            "unrevealable"
        );
    });
}
