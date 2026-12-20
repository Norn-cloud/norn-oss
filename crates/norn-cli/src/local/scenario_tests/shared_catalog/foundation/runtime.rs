use serde_json::{Value, json};

use super::super::run_catalog;
use super::Result;

const RESOURCE_TS: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const synth = Norn.domain({ namespace: "synth", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "synth.editor" })
export const Asset = Norn.object(synth, {
  name: "Asset",
  implements: ["core.Resource"],
  properties: {
    resource_code: T.named("core.code", T.text({ maxBytes: 36 })),
    quantity: T.named("core.quantity", T.decimal({ scale: 6, lo: "-100.000000", hi: "100.000000", additivity: { kind: "semi_additive" } })),
    unit: T.option(T.named("ucum.unit_code", T.text({ maxBytes: 16 }))),
    currency: T.option(T.named("core.code", T.currency())),
    valuation_method: T.option(T.enum(["fifo", "moving_average"])),
  },
})
export const createAsset = Norn.action(synth, {
  id: "create_asset",
  produces: { asset: Asset },
  input: {
    resource_code: Asset.properties.resource_code,
    quantity: Asset.properties.quantity,
    unit: Asset.properties.unit,
    currency: Asset.properties.currency,
    valuation_method: Asset.properties.valuation_method,
  },
  decide: (ctx) => ({
    write: {
      asset: {
        resource_code: ctx.input.resource_code,
        quantity: ctx.input.quantity,
        unit: ctx.input.unit,
        currency: ctx.input.currency,
        valuation_method: ctx.input.valuation_method,
      },
    },
  }),
})
export const adjustAsset = Norn.action(synth, {
  id: "adjust_asset",
  pins: { asset: Asset },
  input: {
    quantity: Asset.properties.quantity,
    unit: Asset.properties.unit,
    currency: Asset.properties.currency,
  },
  decide: (ctx) => ({
    write: {
      asset: {
        quantity: ctx.input.quantity,
        unit: ctx.input.unit,
        currency: ctx.input.currency,
      },
    },
  }),
})
export const editor = Norn.access(synth, {
  id: "editor",
  roles: ["editor"],
  grants: { editor: [createAsset, adjustAsset] },
})"#;

fn action(actor: &Value, name: &str, key: &str, id: &str, input: &Value, expect: &Value) -> Value {
    json!({
        "op": "action",
        "actionId": format!("synth.{name}"),
        "idempotencyKey": key,
        "actor": actor,
        "input": { "ids": { "asset": id }, "input": input },
        "expect": expect,
    })
}

fn asset_input(code: &str, quantity: &str, unit: Option<&str>, currency: Option<&str>) -> Value {
    json!({
        "resource_code": code,
        "quantity": quantity,
        "unit": unit,
        "currency": currency,
        "valuation_method": "fifo",
    })
}

fn measure(quantity: &str, unit: Option<&str>, currency: Option<&str>) -> Value {
    json!({
        "quantity": quantity,
        "unit": unit,
        "currency": currency,
    })
}

fn get_asset(actor: &Value, id: &str, expect: &Value) -> Value {
    json!({
        "op": "get_object",
        "type": "synth.Asset",
        "id": id,
        "actor": actor,
        "expect": expect,
    })
}

#[test]
fn core_resource_foundation_laws_apply_to_custom_workflows() -> Result<()> {
    let editor = json!({ "userId": "e1", "roles": ["editor"] });
    let viewer = json!({ "userId": "v1", "roles": ["viewer"] });
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let authz = json!({ "refusalCode": "authz.denied" });
    let single_measure = json!({ "refusalCode": "core.resource.single_measure" });
    let non_negative = json!({ "refusalCode": "core.resource.non_negative_quantity" });
    let initial = asset_input("RES-01", "10.500000", Some("g"), None);
    let initial_state = json!({
        "version": 1,
        "fields": {
            "resource_code": "RES-01",
            "quantity": 10.5,
            "unit": "g",
            "currency": null,
            "valuation_method": "fifo",
        },
    });
    let updated = measure("4.250000", None, Some("USD"));
    let updated_state = json!({
        "version": 2,
        "fields": {
            "resource_code": "RES-01",
            "quantity": 4.25,
            "unit": null,
            "currency": "USD",
            "valuation_method": "fifo",
        },
    });
    let list_one = json!({
        "op": "list_objects",
        "type": "synth.Asset",
        "actor": editor,
        "expect": { "count": 1 },
    });
    let create = |who: &Value, key: &str, id: &str, body: &Value, expect: &Value| {
        action(who, "create_asset", key, id, body, expect)
    };
    let adjust = |who: &Value, key: &str, body: &Value, expect: &Value| {
        action(who, "adjust_asset", key, "res-1", body, expect)
    };
    let mut steps = vec![
        create(&viewer, "deny-create", "res-denied", &initial, &denied),
        create(&editor, "create-1", "res-1", &initial, &ok),
        create(&editor, "create-1", "res-1", &initial, &replay),
        get_asset(&editor, "res-1", &initial_state),
        get_asset(&viewer, "res-1", &authz),
        adjust(&viewer, "deny-adjust", &updated, &denied),
    ];
    for (tag, code, quantity, unit, currency, reason) in [
        (
            "both",
            "RES-02",
            "2.000000",
            Some("g"),
            Some("USD"),
            &single_measure,
        ),
        ("neither", "RES-03", "2.000000", None, None, &single_measure),
        ("neg", "RES-04", "-1.000000", Some("g"), None, &non_negative),
    ] {
        let body = asset_input(code, quantity, unit, currency);
        steps.push(create(
            &editor,
            &format!("create-{tag}"),
            &format!("res-{tag}"),
            &body,
            reason,
        ));
    }
    steps.extend([
        list_one.clone(),
        get_asset(&editor, "res-1", &initial_state),
        adjust(&editor, "adjust-1", &updated, &ok),
        adjust(&editor, "adjust-1", &updated, &replay),
        get_asset(&editor, "res-1", &updated_state),
        adjust(
            &editor,
            "adjust-both",
            &measure("4.250000", Some("g"), Some("USD")),
            &single_measure,
        ),
        adjust(
            &editor,
            "adjust-neither",
            &measure("4.250000", None, None),
            &single_measure,
        ),
        adjust(
            &editor,
            "adjust-neg",
            &measure("-0.500000", None, Some("USD")),
            &non_negative,
        ),
        get_asset(&editor, "res-1", &updated_state),
        list_one,
    ]);
    run_catalog(RESOURCE_TS, &steps)
}
