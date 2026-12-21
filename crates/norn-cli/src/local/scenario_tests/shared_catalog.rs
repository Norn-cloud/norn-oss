mod cash_variance;
mod catalog_proof;
mod classification;
mod consume;
mod coverage;
mod customization;
mod foundation;
mod measured_metadata;
mod named_values;
mod optional_label;
mod organization;
mod party_unit;
mod private_classification;
mod private_note;
mod purchasing;
mod refined_identity;
mod separate;
mod terminal;
mod text_guards;
mod unit_owner;
mod usage;

use std::error::Error;

use serde_json::{Value, json};

use super::{TempWorkspace, args_for, execute_test};

const CATALOG_TS: &str = include_str!("../../../../../packs/business-catalog/catalog.ts");

fn call(actor: &Value, name: &str, key: &str, ids: &Value, input: &Value, expect: &Value) -> Value {
    json!({
        "op": "action", "actionId": format!("catalog.{name}"), "idempotencyKey": key,
        "actor": actor, "input": { "ids": ids, "input": input }, "expect": expect,
    })
}

fn entry(id: &str, code: &str, kind: &str, price: &str) -> Value {
    let stock = kind == "stock";
    json!({
        "id": id, "code": code, "label": format!("{kind}-{code}"), "entry_kind": kind,
        "unit_code": if kind == "service" { "h" } else { "{each}" }, "currency": if stock { "USD" } else { "EUR" },
        "unit_price": price,
    })
}

fn add(actor: &Value, key: &str, cid: &str, id: &str, body: &Value, expect: &Value) -> Value {
    let ids = json!({ "category": cid, "entry": id });
    call(actor, "create_entry", key, &ids, body, expect)
}

fn act(actor: &Value, key: &str, id: &str, cid: &str, expect: &Value) -> Value {
    let ids = json!({ "entry": id, "category": cid });
    call(actor, "activate_entry", key, &ids, &json!({}), expect)
}

fn get(actor: &Value, ty: &str, id: &str, expect: &Value) -> Value {
    json!({ "op": "get_object", "type": format!("catalog.{ty}"), "id": id, "actor": actor, "expect": expect })
}

fn seed_steps(clerk: &Value) -> Vec<Value> {
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let cat = |id: &str, code: &str, active: bool, sort: Value| {
        let ids = json!({ "category": id });
        let body = json!({ "id": id, "scheme": "catalog", "code": code, "label": format!("Group {code}"), "active": active, "sort_order": sort });
        call(clerk, "create_category", id, &ids, &body, &ok)
    };
    let check = |ty: &str, id: &str, fields: Value| {
        get(clerk, ty, id, &json!({ "version": 1, "fields": fields }))
    };
    let stock = entry("item-stock", "STK-01", "stock", "14.25");
    let svc = entry("item-service", "SVC-01", "service", "85.25");
    let digital = entry("item-download", "DL-01", "digital", "12.00");
    let parts = json!({ "id": "cat-parts", "scheme": "catalog", "code": "PARTS", "label": "Group PARTS", "active": true, "sort_order": 1 });
    let archived = json!({ "active": false, "sort_order": null });
    let stock_f = json!({ "id": "item-stock", "code": "STK-01", "label": "stock-STK-01", "entry_kind": "stock", "unit_code": "{each}", "currency": "USD", "unit_price": 14.25, "track_inventory": true, "status": "draft" });
    let svc_f = json!({ "id": "item-service", "code": "SVC-01", "label": "service-SVC-01", "entry_kind": "service", "unit_code": "h", "currency": "EUR", "unit_price": 85.25, "track_inventory": false, "status": "draft" });
    vec![
        cat("cat-parts", "PARTS", true, json!(1)),
        cat("cat-services", "SERV", true, json!(2)),
        cat("cat-archived", "OLD", false, Value::Null),
        check("Classification", "cat-parts", parts),
        check("Classification", "cat-archived", archived),
        add(clerk, "stock-1", "cat-parts", "item-stock", &stock, &ok),
        add(clerk, "stock-1", "cat-parts", "item-stock", &stock, &replay),
        add(clerk, "svc-1", "cat-services", "item-service", &svc, &ok),
        add(
            clerk,
            "digital-1",
            "cat-services",
            "item-download",
            &digital,
            &ok,
        ),
        check(
            "CatalogEntry",
            "item-download",
            json!({"entry_kind":"digital","track_inventory":false}),
        ),
        check("CatalogEntry", "item-stock", stock_f),
        check("CatalogEntry", "item-service", svc_f),
    ]
}

fn workflow_steps(clerk: &Value, viewer: &Value) -> Vec<Value> {
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let missing = json!({ "refusalCode": "action.target_not_found" });
    let inactive = json!({ "refusalCode": "catalog.inactive_category" });
    let not_draft = json!({ "refusalCode": "catalog.not_draft" });
    let authz = json!({ "refusalCode": "authz.denied" });
    let mut supplied = entry("item-fake", "FAKE-01", "service", "9.50");
    if let Some(fields) = supplied.as_object_mut() {
        fields.insert("track_inventory".to_owned(), json!(true));
    }
    let b1 = entry("item-denied", "DEN-01", "stock", "5.00");
    let b2 = entry("item-bad-1", "BAD-01", "stock", "5.00");
    let b3 = entry("item-bad-2", "BAD-02", "service", "9.00");
    let set_active = |actor: &Value, key: &str, active: bool, expect: &Value| {
        call(
            actor,
            "set_category_active",
            key,
            &json!({"category":"cat-parts"}),
            &json!({"active": active}),
            expect,
        )
    };
    let draft = json!({ "version": 1, "fields": { "status": "draft", "code": "STK-01", "unit_price": 14.25 } });
    let active_s = json!({ "version": 2, "fields": { "status": "active", "entry_kind": "stock", "unit_price": 14.25 } });
    let active_v = json!({ "version": 2, "fields": { "status": "active", "entry_kind": "service", "unit_price": 85.25 } });
    vec![
        add(viewer, "deny-add", "cat-parts", "item-denied", &b1, &denied),
        act(viewer, "deny-act", "item-stock", "cat-parts", &denied),
        get(viewer, "CatalogEntry", "item-stock", &authz),
        add(
            clerk,
            "miss-cat",
            "cat-missing",
            "item-bad-1",
            &b2,
            &missing,
        ),
        add(
            clerk,
            "old-cat",
            "cat-archived",
            "item-bad-2",
            &b3,
            &inactive,
        ),
        add(
            clerk,
            "forged-tracking",
            "cat-services",
            "item-fake",
            &supplied,
            &json!({"refusalCode":"action.invalid_input"}),
        ),
        add(
            clerk,
            "blank-code",
            "cat-parts",
            "item-blank",
            &entry("item-blank", "  ", "stock", "9.50"),
            &json!({"refusalCode":"catalog.blank_code"}),
        ),
        act(clerk, "alt-pin", "item-stock", "cat-services", &missing),
        get(clerk, "CatalogEntry", "item-stock", &draft),
        json!({ "op": "list_objects", "type": "catalog.CatalogEntry", "actor": clerk, "expect": { "count": 3 } }),
        set_active(viewer, "deny-retire", false, &denied),
        set_active(clerk, "retire", false, &ok),
        set_active(clerk, "retire", false, &replay),
        act(clerk, "retired", "item-stock", "cat-parts", &inactive),
        get(clerk, "CatalogEntry", "item-stock", &draft),
        get(
            clerk,
            "Classification",
            "cat-parts",
            &json!({"version":2,"fields":{"active":false}}),
        ),
        set_active(clerk, "restore", true, &ok),
        act(clerk, "act-stock", "item-stock", "cat-parts", &ok),
        act(clerk, "act-stock", "item-stock", "cat-parts", &replay),
        act(clerk, "act-svc", "item-service", "cat-services", &ok),
        act(clerk, "act-stock-2", "item-stock", "cat-parts", &not_draft),
        get(clerk, "CatalogEntry", "item-stock", &active_s),
        get(clerk, "CatalogEntry", "item-service", &active_v),
    ]
}

#[test]
fn shared_catalog_extends_foundation_and_enforces_workflow_and_pins() -> Result<(), Box<dyn Error>>
{
    let clerk = json!({ "userId": "c1", "roles": ["catalog_editor"] });
    let viewer = json!({ "userId": "v1", "roles": ["viewer"] });
    let mut steps = seed_steps(&clerk);
    steps.extend(workflow_steps(&clerk, &viewer));
    run_catalog(CATALOG_TS, &steps)
}

fn run_catalog(definition: &str, steps: &[Value]) -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("shared-catalog")?;
    let source = ws.write("catalog.ts", definition)?;
    let scenario =
        json!({ "name": "shared catalog", "org": "org_demo", "env": "dev", "steps": steps });
    let path = ws.write("shared_catalog.scenario.json", &scenario.to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    args.pack.foundation.foundation = true;
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    Ok(())
}
