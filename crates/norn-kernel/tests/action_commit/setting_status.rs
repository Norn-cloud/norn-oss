use std::collections::{BTreeMap, BTreeSet};

use norn_core::Date;
use norn_ir::v2::closure::LawPolicy;
use norn_ir::v2::core::{Block, CoreProgram, Let, Op, RulePayloadV3, RuleVersionV3};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionRoot, ObjectTypeDef, ObjectTypeName, RuntimeValue, SettingValue, SliceDeclaration,
    SliceKey,
};
use norn_kernel::action_commit::v2_exec::{V2Lifecycle, V2Policy, V2Setting, V2Transition};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionRefusal, CellHost, FactKey, LogicalTime, RefusalCategory,
    TypeCatalog, commit_action,
};
use serde_json::json;

use super::{ORDER, call, draft_order, fact_values};

const ACTION_ID: &str = "commerce.sales_order.route";
const SETTING_KEY: &str = "order.route_status";

struct PolicyAuth {
    policy: V2Policy,
}

impl ActionAuthorizer for PolicyAuth {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.policy)
    }

    fn authorize(&self, _request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn date(year: u16, month: u8, day: u8) -> Result<Date, String> {
    Date::new(year, month, day).ok_or_else(|| "invalid calendar date".to_owned())
}

fn utc_millis(year: i64, month: u32, day: u32, hour: u64) -> Result<u64, String> {
    let days = norn_ir::calendar::days_from_civil(year, month, day)
        .ok_or_else(|| "invalid calendar date".to_owned())?;
    let days = u64::try_from(days).map_err(|error| error.to_string())?;
    let day_ms = days
        .checked_mul(86_400_000)
        .ok_or_else(|| "day overflow".to_owned())?;
    let hour_ms = hour
        .checked_mul(3_600_000)
        .ok_or_else(|| "hour overflow".to_owned())?;
    day_ms
        .checked_add(hour_ms)
        .ok_or_else(|| "timestamp overflow".to_owned())
}

fn order_type() -> Result<ObjectTypeDef, String> {
    serde_json::from_value(json!({
        "name": ORDER,
        "properties": [{
            "id": "status",
            "type": {
                "kind": "enum",
                "values": [
                    {"value": "draft"},
                    {"value": "approved"},
                    {"value": "review"}
                ]
            },
            "default": "draft"
        }],
        "lifecycles": [{
            "property": "status",
            "initial": ["draft"],
            "terminal": ["approved", "review"],
            "transitions": [
                {"id": "route", "from": ["draft"], "to": "approved"},
                {"id": "route", "from": ["draft"], "to": "review"}
            ]
        }]
    }))
    .map_err(|error| error.to_string())
}

fn setting_status_rule() -> RulePayloadV3 {
    let status_ty = CoreType::Enum {
        values: BTreeSet::from([
            "draft".to_owned(),
            "approved".to_owned(),
            "review".to_owned(),
        ]),
    };
    RulePayloadV3 {
        rule_id: format!("{ACTION_ID}.write.status"),
        rule_version: RuleVersionV3::V3,
        params: BTreeMap::new(),
        output: status_ty.clone(),
        slice: vec![SliceDeclaration {
            name: "order".to_owned(),
            object_type: ObjectTypeName(ORDER.to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: status_ty,
                    op: Op::ReadSetting {
                        key: SETTING_KEY.to_owned(),
                        as_of: None,
                    },
                }],
                result: ValueId::from_raw(0),
            },
        },
        bound: None,
        on_unknown: LawPolicy::ImplicitRefusal,
    }
}

fn route_action(timezone: Option<&str>) -> Result<ActionRoot, String> {
    let rule = serde_json::to_value(setting_status_rule()).map_err(|error| error.to_string())?;
    let mut action_ext = json!({
        "contract": {
            "actionId": ACTION_ID,
            "actionVersion": "2",
            "bindings": [{
                "name": "order",
                "objectType": ORDER,
                "mode": "pin"
            }]
        },
        "inputSchema": {},
        "slice": [{
            "key": "triggerObject",
            "name": "order",
            "objectType": ORDER
        }],
        "writes": [{
            "binding": "order",
            "property": "status",
            "rule": rule
        }],
        "preconditions": [],
        "access": "commerce.policy",
        "scope": ["org", "environment"]
    });
    if let Some(tz) = timezone
        && let Some(object) = action_ext.as_object_mut()
    {
        object.insert("timezone".to_owned(), json!(tz));
    }
    serde_json::from_value(json!({
        "actionId": ACTION_ID,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": false,
        "ledgered": true,
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "access": {"artifactId": "commerce.policy.policy", "version": "1.0.0"},
        "extensions": {
            "norn.v2/1.0.0": {
                "action": action_ext
            }
        }
    }))
    .map_err(|error| error.to_string())
}

fn policy_with_settings(versions: Vec<V2Setting>) -> V2Policy {
    let mut policy = V2Policy::default();
    policy.lifecycles.insert(
        ObjectTypeName(ORDER.to_owned()),
        vec![V2Lifecycle {
            property: "status".to_owned(),
            initial: vec!["draft".to_owned()],
            transitions: vec![
                V2Transition {
                    id: "route".to_owned(),
                    from: vec!["draft".to_owned()],
                    to: "approved".to_owned(),
                },
                V2Transition {
                    id: "route".to_owned(),
                    from: vec!["draft".to_owned()],
                    to: "review".to_owned(),
                },
            ],
        }],
    );
    policy.settings.insert(SETTING_KEY.to_owned(), versions);
    policy
}

fn route_call<'a>(
    action: &'a ActionRoot,
    order_id: &str,
    key: &str,
    now_ms: u64,
) -> ActionCall<'a> {
    let mut request = call(action, order_id, key);
    request.turn.now = LogicalTime::from_millis(now_ms);
    request
}

#[test]
fn setting_enum_status_write_records_transition_target() -> Result<(), String> {
    let order_def = order_type()?;
    let catalog = TypeCatalog::new([&order_def]);
    let action = route_action(None)?;
    let policy = policy_with_settings(vec![V2Setting {
        from: date(2026, 1, 1)?,
        to: Some(date(2026, 12, 31)?),
        value: SettingValue::Text("approved".to_owned()),
    }]);
    let auth = PolicyAuth { policy };
    let (mut cell, order_key) = draft_order("so-1");
    let mut call = route_call(&action, "so-1", "in-window", utc_millis(2026, 6, 15, 0)?);

    let outcome = commit_action(&mut cell, &catalog, &call, &auth)
        .map_err(|error| format!("commit refused: {error:?}"))?;
    let ActionOutcome::Committed { record, .. } = outcome else {
        return Err("expected committed outcome".to_owned());
    };
    assert_eq!(record.from, "draft");
    assert_eq!(record.to, "approved");

    let record_key = FactKey::new(ACTION_CALL_TYPE, format!("{ACTION_ID}/in-window"));
    let Ok(record_state) = cell.load(&record_key);
    let persisted = record_state
        .values
        .as_ref()
        .and_then(ActionCallRecord::from_values)
        .ok_or_else(|| "missing persisted action call record".to_owned())?;
    assert_eq!(persisted.from, "draft");
    assert_eq!(persisted.to, "approved");

    let stored = fact_values(&cell, &order_key);
    assert_eq!(
        stored.get("status").and_then(RuntimeValue::as_str),
        Some("approved")
    );

    call.turn.now = LogicalTime::from_millis(utc_millis(2027, 1, 1, 0)?);
    let replayed = commit_action(&mut cell, &catalog, &call, &auth)
        .map_err(|error| format!("replay refused: {error:?}"))?;
    let ActionOutcome::Replayed { record: replay } = replayed else {
        return Err("expected replayed outcome".to_owned());
    };
    assert_eq!(replay.from, "draft");
    assert_eq!(replay.to, "approved");
    Ok(())
}

#[test]
fn setting_enum_status_write_refuses_outside_effective_window() -> Result<(), String> {
    let order_def = order_type()?;
    let catalog = TypeCatalog::new([&order_def]);
    let action = route_action(None)?;
    let policy = policy_with_settings(vec![V2Setting {
        from: date(2026, 1, 1)?,
        to: Some(date(2026, 12, 31)?),
        value: SettingValue::Text("approved".to_owned()),
    }]);
    let auth = PolicyAuth { policy };
    let (mut cell, order_key) = draft_order("so-2");
    let call = route_call(
        &action,
        "so-2",
        "outside-window",
        utc_millis(2026, 12, 31, 0)?,
    );

    let result = commit_action(&mut cell, &catalog, &call, &auth);
    let Err(ActionRefusal::V2Domain { category, refusal }) = result else {
        return Err("expected v2 domain refusal".to_owned());
    };
    assert_eq!(category, RefusalCategory::Precondition);
    assert_eq!(refusal.code, "core.trap");

    let stored = fact_values(&cell, &order_key);
    assert_eq!(
        stored.get("status").and_then(RuntimeValue::as_str),
        Some("draft")
    );

    let record_key = FactKey::new(ACTION_CALL_TYPE, format!("{ACTION_ID}/outside-window"));
    let Ok(record_state) = cell.load(&record_key);
    assert!(!record_state.exists());
    Ok(())
}

#[test]
fn setting_enum_status_write_uses_action_timezone_date() -> Result<(), String> {
    let order_def = order_type()?;
    let catalog = TypeCatalog::new([&order_def]);
    let action = route_action(Some("America/New_York"))?;
    let policy = policy_with_settings(vec![
        V2Setting {
            from: date(2025, 1, 1)?,
            to: Some(date(2026, 1, 1)?),
            value: SettingValue::Text("review".to_owned()),
        },
        V2Setting {
            from: date(2026, 1, 1)?,
            to: Some(date(2027, 1, 1)?),
            value: SettingValue::Text("approved".to_owned()),
        },
    ]);
    let auth = PolicyAuth { policy };
    let (mut cell, order_key) = draft_order("so-3");
    let call = route_call(&action, "so-3", "tz-boundary", utc_millis(2026, 1, 1, 2)?);

    let outcome = commit_action(&mut cell, &catalog, &call, &auth)
        .map_err(|error| format!("commit refused: {error:?}"))?;
    let ActionOutcome::Committed { record, .. } = outcome else {
        return Err("expected committed outcome".to_owned());
    };
    assert_eq!(record.from, "draft");
    assert_eq!(record.to, "review");

    let record_key = FactKey::new(ACTION_CALL_TYPE, format!("{ACTION_ID}/tz-boundary"));
    let Ok(record_state) = cell.load(&record_key);
    let persisted = record_state
        .values
        .as_ref()
        .and_then(ActionCallRecord::from_values)
        .ok_or_else(|| "missing persisted action call record".to_owned())?;
    assert_eq!(persisted.from, "draft");
    assert_eq!(persisted.to, "review");

    let stored = fact_values(&cell, &order_key);
    assert_eq!(
        stored.get("status").and_then(RuntimeValue::as_str),
        Some("review")
    );
    Ok(())
}
