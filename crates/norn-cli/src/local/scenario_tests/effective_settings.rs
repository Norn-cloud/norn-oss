use std::error::Error;

use serde_json::{Value, json};

use super::{TempWorkspace, args_for, execute_test};

const JAN_01_2026_MS: u64 = 1_767_225_600_000;
const DAY_MS: u64 = 86_400_000;

const EFFECTIVE_SETTINGS_TS: &str = r#"import { Norn, T, E } from "@norn/authoring/v2"

export const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "ops.desk",
})

export const cap = Norn.setting(ops, {
  key: "cap",
  type: T.int({ lo: 0, hi: 20 }),
  value: 10,
  effectiveFrom: "2026-01-02",
  effectiveTo: "2026-01-04",
})

export const Quota = Norn.object(ops, {
  name: "Quota",
  implements: ["ops.WorkItem"],
  properties: {
    requested: T.int({ lo: 0, hi: 20 }),
    applied: T.int({ lo: 0, hi: 20 }),
  },
})

export const overCap = Norn.refusal(ops, { code: "over_cap" })

export const record = Norn.action(ops, {
  id: "record",
  produces: { quota: Quota },
  input: { requested: Quota.properties.requested },
  refusal: [overCap],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.requested > E.readSetting(cap), overCap)],
    write: {
      quota: {
        requested: ctx.input.requested,
        applied: E.readSetting(cap),
      },
    },
  }),
})

export const recordConst = Norn.action(ops, {
  id: "record_const",
  produces: { quota: Quota },
  input: { requested: Quota.properties.requested },
  refusal: [overCap],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.requested > cap, overCap)],
    write: {
      quota: {
        requested: ctx.input.requested,
        applied: cap,
      },
    },
  }),
})

export const desk = Norn.access(ops, {
  id: "desk",
  roles: ["member"],
})
"#;

fn call(action: &str, actor: &Value, key: &str, id: &str, requested: i64, expect: &Value) -> Value {
    json!({
        "op": "action",
        "actionId": format!("ops.{action}"),
        "idempotencyKey": key,
        "actor": actor,
        "input": { "ids": { "quota": id }, "input": { "requested": requested } },
        "expect": expect,
    })
}

fn get(actor: &Value, id: &str, expect: &Value) -> Value {
    json!({
        "op": "get_object",
        "type": "ops.Quota",
        "id": id,
        "actor": actor,
        "expect": expect,
    })
}

#[test]
fn effective_setting_reads_enforce_window_boundaries_and_keep_constant_control()
-> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("effective-settings")?;
    let source = ws.write("model.ts", EFFECTIVE_SETTINGS_TS)?;
    let member = json!({ "userId": "m1", "roles": ["member"] });
    let guest = json!({ "userId": "g1", "roles": ["guest"] });
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let trap = json!({ "refusalCode": "core.trap" });
    let missing = json!({ "refusalCode": "object.not_found" });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let authz = json!({ "refusalCode": "authz.denied" });
    let over = json!({ "refusalCode": "ops.over_cap" });
    let tick = || json!({ "op": "advance_clock", "ms": DAY_MS });
    let row = |requested: i64| json!({ "version": 1, "fields": { "requested": requested, "applied": 10 } });
    let list = |count: usize| json!({ "op": "list_objects", "type": "ops.Quota", "actor": member, "expect": { "count": count } });
    let scenario = json!({
        "name": "effective settings runtime",
        "org": "org_demo",
        "env": "dev",
        "clockMs": JAN_01_2026_MS,
        "steps": [
            call("record", &member, "before", "before", 10, &trap),
            get(&member, "before", &missing),
            list(0),
            call("record_const", &member, "const-before", "const-before", 10, &ok),
            get(&member, "const-before", &row(10)),
            tick(),
            call("record", &guest, "denied-role", "denied-role", 10, &denied),
            get(&member, "denied-role", &missing),
            call("record", &member, "over", "over", 11, &over),
            get(&member, "over", &missing),
            call("record", &member, "in-window", "in-window", 10, &ok),
            call("record", &member, "in-window", "in-window", 10, &replay),
            get(&member, "in-window", &row(10)),
            get(&guest, "in-window", &authz),
            tick(),
            call("record", &member, "last-day", "last-day", 8, &ok),
            get(&member, "last-day", &row(8)),
            tick(),
            call("record", &member, "at-end", "at-end", 10, &trap),
            get(&member, "at-end", &missing),
            call("record_const", &member, "const-end", "const-end", 10, &ok),
            get(&member, "const-end", &row(10)),
            list(4),
        ],
    });
    let path = ws.write("effective_settings.scenario.json", &scenario.to_string())?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    let report: Value = serde_json::from_str(&run.stdout)?;
    assert_eq!(report.get("ok"), Some(&json!(true)), "{run:?}");
    Ok(())
}
