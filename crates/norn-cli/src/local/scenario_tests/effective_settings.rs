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

const SCALAR_SETTINGS_TS: &str = r#"import { Norn, T, E } from "@norn/authoring/v2"

export const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "ops.desk",
})

export const settlementCurrency = Norn.setting(ops, {
  key: "settlement_currency",
  type: T.currency(),
  value: "USD",
  effectiveFrom: "2026-01-02",
  effectiveTo: "2026-01-04",
})

export const cutoff = Norn.setting(ops, {
  key: "cutoff",
  type: T.instant(),
  value: "2026-01-02T12:00:00Z",
  effectiveFrom: "2026-01-02",
  effectiveTo: "2026-01-04",
})

export const maxWait = Norn.setting(ops, {
  key: "max_wait",
  type: T.duration(),
  value: "PT300S",
  effectiveFrom: "2026-01-02",
  effectiveTo: "2026-01-04",
})

export const Schedule = Norn.object(ops, {
  name: "Schedule",
  implements: ["ops.WorkItem"],
  properties: {
    currency: T.currency(),
    cutoff: T.instant(),
    max_wait: T.duration(),
  },
})

export const wrongCurrency = Norn.refusal(ops, { code: "wrong_currency" })
export const pastCutoff = Norn.refusal(ops, { code: "past_cutoff" })
export const waitTooLong = Norn.refusal(ops, { code: "wait_too_long" })

export const record = Norn.action(ops, {
  id: "record",
  produces: { entry: Schedule },
  input: {
    currency: Schedule.properties.currency,
    at: Schedule.properties.cutoff,
    wait: Schedule.properties.max_wait,
  },
  refusal: [wrongCurrency, pastCutoff, waitTooLong],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.currency !== E.readSetting(settlementCurrency), wrongCurrency),
      Norn.refuseIf(ctx.input.at > E.readSetting(cutoff), pastCutoff),
      Norn.refuseIf(ctx.input.wait > E.readSetting(maxWait), waitTooLong),
    ],
    write: {
      entry: {
        currency: E.readSetting(settlementCurrency),
        cutoff: E.readSetting(cutoff),
        max_wait: E.readSetting(maxWait),
      },
    },
  }),
})

export const desk = Norn.access(ops, {
  id: "desk",
  roles: ["member"],
})
"#;

fn schedule_call(actor: &Value, key: &str, id: &str, input: &Value, expect: &Value) -> Value {
    json!({
        "op": "action",
        "actionId": "ops.record",
        "idempotencyKey": key,
        "actor": actor,
        "input": { "ids": { "entry": id }, "input": input },
        "expect": expect,
    })
}

fn schedule_get(actor: &Value, id: &str, expect: &Value) -> Value {
    json!({
        "op": "get_object",
        "type": "ops.Schedule",
        "id": id,
        "actor": actor,
        "expect": expect,
    })
}

#[test]
fn effective_scalar_settings_enforce_guards_writes_and_windows() -> Result<(), Box<dyn Error>> {
    let ws = TempWorkspace::new("effective-scalar-settings")?;
    let source = ws.write("model.ts", SCALAR_SETTINGS_TS)?;
    let member = json!({ "userId": "m1", "roles": ["member"] });
    let guest = json!({ "userId": "g1", "roles": ["guest"] });
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let trap = json!({ "refusalCode": "core.trap" });
    let missing = json!({ "refusalCode": "object.not_found" });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let authz = json!({ "refusalCode": "authz.denied" });
    let wrong_currency = json!({ "refusalCode": "ops.wrong_currency" });
    let past_cutoff = json!({ "refusalCode": "ops.past_cutoff" });
    let wait_too_long = json!({ "refusalCode": "ops.wait_too_long" });
    let input = |currency: &str, at: &str, wait: &str| json!({ "currency": currency, "at": at, "wait": wait });
    let valid = || input("USD", "2026-01-02T11:00:00Z", "PT60S");
    let row = json!({
        "version": 1,
        "fields": { "currency": "USD", "cutoff": "2026-01-02T12:00:00Z", "max_wait": "PT300S" },
    });
    let scenario = json!({
        "name": "effective scalar settings runtime",
        "org": "org_demo",
        "env": "dev",
        "clockMs": JAN_01_2026_MS,
        "steps": [
            schedule_call(&member, "before", "before", &valid(), &trap),
            schedule_get(&member, "before", &missing),
            json!({ "op": "advance_clock", "ms": DAY_MS }),
            schedule_call(&guest, "denied", "denied", &valid(), &denied),
            schedule_call(&member, "wrong-currency", "wrong-currency", &input("EUR", "2026-01-02T11:00:00Z", "PT60S"), &wrong_currency),
            schedule_get(&member, "wrong-currency", &missing),
            schedule_call(&member, "past-cutoff", "past-cutoff", &input("USD", "2026-01-02T12:00:01Z", "PT60S"), &past_cutoff),
            schedule_get(&member, "past-cutoff", &missing),
            schedule_call(&member, "wait-too-long", "wait-too-long", &input("USD", "2026-01-02T11:00:00Z", "PT301S"), &wait_too_long),
            schedule_get(&member, "wait-too-long", &missing),
            schedule_call(&member, "in-window", "in-window", &valid(), &ok),
            schedule_call(&member, "in-window", "in-window", &valid(), &replay),
            schedule_get(&member, "in-window", &row),
            schedule_get(&guest, "in-window", &authz),
            json!({ "op": "advance_clock", "ms": 2 * DAY_MS }),
            schedule_call(&member, "at-end", "at-end", &valid(), &trap),
            schedule_get(&member, "at-end", &missing),
            json!({ "op": "list_objects", "type": "ops.Schedule", "actor": &member, "expect": { "count": 1 } }),
        ],
    });
    let path = ws.write(
        "effective_scalar_settings.scenario.json",
        &scenario.to_string(),
    )?;
    let mut args = args_for(vec![path]);
    args.pack.source = Some(source);
    let run = execute_test(&args);
    assert_eq!(run.exit_code, 0, "{run:?}");
    let report: Value = serde_json::from_str(&run.stdout)?;
    assert_eq!(report.get("ok"), Some(&json!(true)), "{run:?}");
    Ok(())
}
