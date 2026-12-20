use std::error::Error;

use serde_json::{Value, json};

use super::{TempWorkspace, args_for, execute_test};

const CATALOG_TS: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const catalog = Norn.domain({ namespace: "catalog", version: "1.0.0", scope: ["org", "environment"], access: "catalog.editor" })
export const Classification = Norn.object(catalog, { name: "Classification", extends: "core.TaxonomyTerm", properties: {} })
export const CatalogEntry = Norn.object(catalog, {
  name: "CatalogEntry", extends: "canon.Item",
  properties: {
    entry_kind: T.enum(["stock", "service"]), unit_code: T.text({ maxBytes: 16 }), currency: T.enum(["USD", "EUR"]),
    unit_price: T.decimal({ scale: 2, lo: "0.01", hi: "100000.00", currencySource: { property: "currency" }, additivity: { kind: "non_additive" } }),
    track_inventory: T.bool(),
  },
  links: { category: T.link(Classification, "one") },
  invariants: {
    stock_tracks_inventory: (entry) => entry.entry_kind !== "stock" || entry.track_inventory,
    service_untracked: (entry) => entry.entry_kind !== "service" || !entry.track_inventory,
  },
  unique: [["code"]], lifecycle: { states: ["draft", "active"], initial: "draft" },
})
export const BlankCode = Norn.refusal(catalog, { code: "blank_code" })
export const InactiveCategory = Norn.refusal(catalog, { code: "inactive_category" })
export const NotDraft = Norn.refusal(catalog, { code: "not_draft", status: "conflict" })
export const createCategory = Norn.action(catalog, {
  id: "create_category", produces: { category: Classification }, refusal: [BlankCode],
  input: { id: Classification.properties.id, scheme: Classification.properties.scheme, code: Classification.properties.code, label: Classification.properties.label, active: Classification.properties.active, sort_order: Classification.properties.sort_order },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(ctx.input.code) === 0, BlankCode)],
    write: { category: { id: ctx.input.id, scheme: ctx.input.scheme, code: ctx.input.code, label: ctx.input.label, active: ctx.input.active, sort_order: ctx.input.sort_order } },
  }),
})
export const createEntry = Norn.action(catalog, {
  id: "create_entry", pins: { category: Classification }, produces: { entry: CatalogEntry }, refusal: [BlankCode, InactiveCategory],
  input: { id: CatalogEntry.properties.id, code: CatalogEntry.properties.code, label: CatalogEntry.properties.label, entry_kind: CatalogEntry.properties.entry_kind, unit_code: CatalogEntry.properties.unit_code, currency: CatalogEntry.properties.currency, unit_price: CatalogEntry.properties.unit_price, track_inventory: CatalogEntry.properties.track_inventory },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(ctx.input.code) === 0, BlankCode), Norn.refuseIf(!ctx.category.active, InactiveCategory)],
    write: { entry: { id: ctx.input.id, code: ctx.input.code, label: ctx.input.label, entry_kind: ctx.input.entry_kind, unit_code: ctx.input.unit_code, currency: ctx.input.currency, unit_price: ctx.input.unit_price, track_inventory: ctx.input.track_inventory, category: ctx.category, status: "draft" } },
  }),
})
export const activateEntry = Norn.action(catalog, {
  id: "activate_entry", pins: { entry: CatalogEntry, category: Classification }, refusal: [NotDraft, InactiveCategory],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.entry.status !== "draft", NotDraft), Norn.refuseIf(!ctx.category.active, InactiveCategory)],
    write: { entry: { status: "active" } },
  }),
})
export const editor = Norn.access(catalog, { id: "editor", roles: ["clerk"], grants: { clerk: [createCategory, createEntry, activateEntry] } })
"#;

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
        "unit_code": if stock { "EA" } else { "HR" }, "currency": if stock { "USD" } else { "EUR" },
        "unit_price": price, "track_inventory": stock,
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
    let parts = json!({ "id": "cat-parts", "scheme": "catalog", "code": "PARTS", "label": "Group PARTS", "active": true, "sort_order": 1 });
    let archived = json!({ "active": false, "sort_order": null });
    let stock_f = json!({ "id": "item-stock", "code": "STK-01", "label": "stock-STK-01", "entry_kind": "stock", "unit_code": "EA", "currency": "USD", "unit_price": "14.25", "track_inventory": true, "status": "draft" });
    let svc_f = json!({ "id": "item-service", "code": "SVC-01", "label": "service-SVC-01", "entry_kind": "service", "unit_code": "HR", "currency": "EUR", "unit_price": "85.25", "track_inventory": false, "status": "draft" });
    vec![
        cat("cat-parts", "PARTS", true, json!(1)),
        cat("cat-services", "SERV", true, json!(2)),
        cat("cat-archived", "OLD", false, Value::Null),
        check("Classification", "cat-parts", parts),
        check("Classification", "cat-archived", archived),
        add(clerk, "stock-1", "cat-parts", "item-stock", &stock, &ok),
        add(clerk, "stock-1", "cat-parts", "item-stock", &stock, &replay),
        add(clerk, "svc-1", "cat-services", "item-service", &svc, &ok),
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
    let b1 = entry("item-denied", "DEN-01", "stock", "5.00");
    let b2 = entry("item-bad-1", "BAD-01", "stock", "5.00");
    let b3 = entry("item-bad-2", "BAD-02", "service", "9.00");
    let draft = json!({ "version": 1, "fields": { "status": "draft", "code": "STK-01", "unit_price": "14.25" } });
    let active_s = json!({ "version": 2, "fields": { "status": "active", "entry_kind": "stock", "unit_price": "14.25" } });
    let active_v = json!({ "version": 2, "fields": { "status": "active", "entry_kind": "service", "unit_price": "85.25" } });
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
        act(clerk, "alt-pin", "item-stock", "cat-services", &missing),
        get(clerk, "CatalogEntry", "item-stock", &draft),
        json!({ "op": "list_objects", "type": "catalog.CatalogEntry", "actor": clerk, "expect": { "count": 2 } }),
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
    let ws = TempWorkspace::new("shared-catalog")?;
    let source = ws.write("catalog.ts", CATALOG_TS)?;
    let clerk = json!({ "userId": "c1", "roles": ["clerk"] });
    let viewer = json!({ "userId": "v1", "roles": ["viewer"] });
    let mut steps = seed_steps(&clerk);
    steps.extend(workflow_steps(&clerk, &viewer));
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
